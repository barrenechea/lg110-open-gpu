/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx (Loongson LG100/LG110) shader-ISA encoder -- C11 port.
 * Byte-exact port of tools/isa/lg1xx_asm.py (enc_* + operand rules) with the
 * full opcode tables from tools/isa/lg1xx_opmap.py.
 */
#include "lg1xx_encoder.h"

#include <assert.h>     /* emit_src_literals invariant (GOV-0053 (6)) */
#include <stdio.h>      /* lg1xx_enc_ds one-shot diagnostic (LG1XX_ENC_DIAG) */
#include <stdlib.h>     /* MTBUF P4a env gate (getenv) */
#include <string.h>

/* ------------------------------------------------------------------ */
/* Operand resolution                                                  */
/* ------------------------------------------------------------------ */

/* Register name -> 8-bit field.  Handles "m0", "vcc", "exec", "scc", "s<N>",
 * "v<N>", "s[N:M]", "v[N:M]" (the pair/group base is the first number).
 * Special scalar registers are GCN-verbatim (开源复用清单.md §1.12 / B5 §3.8):
 * m0=0x7C, vcc=0x6A (32-bit, wave32 has no hi half), exec=0x7E, scc=0xFD.
 * Returns 0 on success. */
static int parse_reg(const char *r, uint8_t *field)
{
    unsigned n = 0;

    /* Defense in depth (ORACLE-EXHAUSTIVE.md §2.4): every string-taking encoder
     * entry point funnels through here, so a single NULL guard makes them all
     * null-safe instead of SIGSEGV-ing in strcmp.  Byte-neutral for non-NULL. */
    if (r == NULL)
        return -1;
    if (strcmp(r, "m0") == 0) {
        *field = 0x7C;
        return 0;
    }
    if (strcmp(r, "vcc") == 0) {
        *field = 0x6A;
        return 0;
    }
    if (strcmp(r, "exec") == 0) {
        *field = 0x7E;
        return 0;
    }
    if (strcmp(r, "scc") == 0) {
        *field = 0xFD;
        return 0;
    }
    if (r[0] != 's' && r[0] != 'v')
        return -1;

    const char *p = r + 1;
    if (*p == '[') {
        p++;                       /* skip '[' */
        while (*p >= '0' && *p <= '9') { n = n * 10 + (unsigned)(*p - '0'); p++; }
        /* *p is now ':' or ']' (or end); base already captured */
    } else {
        while (*p >= '0' && *p <= '9') { n = n * 10 + (unsigned)(*p - '0'); p++; }
        if (*p != '\0')
            return -1;
    }

    if (n >= 0x67)                 /* register number must be < 0x67 */
        return -1;
    *field = (uint8_t)(n & 0x7F);
    return 0;
}

static int operand_is_vgpr(lg1xx_operand op)
{
    return op.kind == LG1XX_OP_REG && op.u.reg[0] == 'v';
}

/* Resolve an operand into an 8-bit field (+ optional trailing literal).
 * Returns 0 on success. */
static int resolve_operand(lg1xx_operand op, uint8_t *field, uint32_t *literal,
                           int *has_literal)
{
    *has_literal = 0;
    switch (op.kind) {
    case LG1XX_OP_NONE:
        *field = 0;
        return 0;
    case LG1XX_OP_REG:
        return parse_reg(op.u.reg, field);
    case LG1XX_OP_IMM: {
        int32_t v = op.u.imm;
        if (v >= 0 && v <= 64) {
            *field = (uint8_t)(0x80 + v);
        } else if (v >= -16 && v <= -1) {
            *field = (uint8_t)(0xC0 + (-v));
        } else {
            *field = 0xFF;
            *literal = (uint32_t)v;
            *has_literal = 1;
        }
        return 0;
    }
    case LG1XX_OP_FIMM: {
        float v = op.u.fimm;
        uint8_t f = 0xFF;
        int hit = 1;
        if (v == 0.5f)      f = 0xF0;
        else if (v == -0.5f) f = 0xF1;
        else if (v == 1.0f)  f = 0xF2;
        else if (v == -1.0f) f = 0xF3;
        else if (v == 2.0f)  f = 0xF4;
        else if (v == -2.0f) f = 0xF5;
        else if (v == 4.0f)  f = 0xF6;
        else if (v == -4.0f) f = 0xF7;
        else hit = 0;
        *field = f;
        if (!hit) {
            memcpy(literal, &v, 4);   /* IEEE-754 bit pattern */
            *has_literal = 1;
        }
        return 0;
    }
    }
    return -1;
}

/* Emit trailing 32-bit literal words for the source operands, in operand order.
 *
 * CLOSED SEMANTICS (GOV-0053 (6), proven statically from the binary):
 *   encodeInstruction @0x1b80200 appends AT MOST ONE trailing literal dword and
 *   then returns.  The operand scan (0x1b802f0 `ld.hu NumOperands`;
 *   0x1b8030c `bl isLGXXSrcOperand`) walks operand indices ASCENDING, and the
 *   only operand whose field byte compares equal to 0xFF (0x1b8034c
 *   `bne $a0,$s8=255`) gets its 4 bytes emitted by the byte loop
 *   0x1b80368-0x1b80384.  That loop's only back-edge is 0x1b80384 -> 0x1b80370
 *   (the 4-byte loop itself); control FALLS THROUGH to the epilogue
 *   0x1b80388 -> 0x1b8039c -> 0x1b803c0 `ret`.  There is NO branch back to the
 *   operand-loop head 0x1b803e0, i.e. no second literal is ever appended.
 *   Upstream LLVM 8.0.1 AMDGPUMCCodeEmitter.cpp:490-491 breaks after the first
 *   literal as well.  Also 0x1b802e8-0x1b802ec (`li $t0,4; bltu $t0,$s2`) skips
 *   this whole block when the converted width Size > 4 (SMEM/VOP3/EXP/DS/SOPK).
 *
 * IN-TREE INVARIANT (verified by enumeration, GOV-0053 (6) reachability report):
 *   a 0xFF field is produced ONLY by a NON-INLINE constant, and every non-inline
 *   constant in this tree is first materialised into an SGPR by a SINGLE-SOURCE
 *   `s_mov_b32` (SOP1):
 *     - lg1xx_aco_isel.cpp:375-389 `const_operand()` non-inline arm is reachable
 *       only from `materialize_const_sgpr()` (:402), which appends Opcode::
 *       s_mov_b32 with exactly one src;  the other imm producers in isel are all
 *       inline (0, 1, -1, 1.0f, -1.0f — :441/:577/:1653/:2336/:2618/:2635/
 *       :2648/:2669/:2819) except the exec masks at :1659-:1663, which are
 *       src[0] of an s_mov_b32;
 *     - lg1xx_compiler.c:379 and :711 both feed `lg1xx_enc_sop1(...MOV_B32...)`
 *       with one source (`lg1xx_materialize_const_sgpr`, :362);
 *     - every >=2-source site takes its operands from `resolve_src()`
 *       (lg1xx_aco_isel.cpp:1839), which routes non-inline constants through
 *       `materialize_const_sgpr()` (:402) as well — never as a raw 0xFF field.
 *   Hence at most one literal can ever be present, so "emit all" and the closed
 *   "emit the first only" agree on every input this tree can produce.
 *
 * ⛔ DO NOT simply relax the assert: if some future change does produce a second
 *    literal, the closed hardware/compiler would DROP it, so closed behaviour
 *    (emit the FIRST only, ascending operand order) must be implemented first. */
static int emit_src_literals(uint32_t *out, int n, const uint32_t *lits,
                             const int *has_lit)
{
    int k = 0, i;
    for (i = 0; i < n; i++)
        if (has_lit[i])
            out[k++] = lits[i];
    assert(k <= 1 && "two literal sources: closed emits only the first "
                     "(GOV-0053 (6)); see emit_src_literals comment");
    return k;
}

/* ------------------------------------------------------------------ */
/* Instruction families                                                */
/* ------------------------------------------------------------------ */

int lg1xx_enc_sopp(uint32_t *out, lg1xx_sopp_op op, uint16_t imm16)
{
    out[0] = (0xE0u << 24) | ((uint32_t)(imm16 & 0xFFFF) << 8) | (uint32_t)op;
    return 1;
}

int lg1xx_enc_smem(uint32_t *out, lg1xx_smem_op op, const char *sdst,
                   const char *sbase, uint32_t imm)
{
    uint8_t sd, sb;
    if (parse_reg(sdst, &sd) != 0 || parse_reg(sbase, &sb) != 0)
        return -1;
    out[0] = (0xC9u << 24) | ((uint32_t)sd << 16) | ((uint32_t)sb << 8) | (uint32_t)op;
    out[1] = imm;
    return 2;
}

int lg1xx_enc_sop1(uint32_t *out, lg1xx_sop1_op op, lg1xx_operand src0,
                   const char *sdst)
{
    uint8_t f0, sd, lit_flag;
    uint32_t lit0;
    int has0;
    if (resolve_operand(src0, &f0, &lit0, &has0) != 0 || parse_reg(sdst, &sd) != 0)
        return -1;
    out[0] = (0xD4u << 24) | ((uint32_t)op << 16) | ((uint32_t)f0 << 8) | (uint32_t)sd;
    lit_flag = has0 ? 1 : 0;
    if (has0)
        out[1] = lit0;
    return 1 + (int)lit_flag;
}

int lg1xx_enc_sop2(uint32_t *out, lg1xx_sop2_op op, lg1xx_operand src0,
                   lg1xx_operand src1, const char *sdst)
{
    uint8_t prefix = (uint8_t)((unsigned)op >> 1);
    uint8_t variant = (uint8_t)((unsigned)op & 1u);
    uint8_t f0, f1, sd;
    uint32_t lit[2];
    int has[2];
    if (resolve_operand(src0, &f0, &lit[0], &has[0]) != 0 ||
        resolve_operand(src1, &f1, &lit[1], &has[1]) != 0 ||
        parse_reg(sdst, &sd) != 0)
        return -1;
    out[0] = ((uint32_t)prefix << 24) | ((uint32_t)f1 << 16) | ((uint32_t)f0 << 8) |
             (uint32_t)(sd | (variant << 7));
    return 1 + emit_src_literals(out + 1, 2, lit, has);
}

int lg1xx_enc_sopc(uint32_t *out, lg1xx_sopc_op op, lg1xx_operand src0,
                   lg1xx_operand src1)
{
    uint8_t f0, f1;
    uint32_t lit[2];
    int has[2];
    if (resolve_operand(src0, &f0, &lit[0], &has[0]) != 0 ||
        resolve_operand(src1, &f1, &lit[1], &has[1]) != 0)
        return -1;
    out[0] = (0xC0u << 24) | ((uint32_t)f1 << 16) | ((uint32_t)f0 << 8) | (uint32_t)op;
    return 1 + emit_src_literals(out + 1, 2, lit, has);
}

/* SOPK (scalar 立即数操作).  字节布局 PROVEN (闭源 libloong-gpucomp.so.1
 * decode_SOPK @0x1a4b0f8 逐指令模拟, 并与 InstBits 内部模板互验):
 *   final word0 = 0x80000000 | op<<24 | imm16<<8 | sdst
 *   byte3 = 0x80 | op(5b), byte2 = imm[15:8], byte1 = imm[7:0], byte0 = sdst(7b)。
 * 内部模板: S_MOVK_I32_vi=0xb0000000 (op 0), S_CMOVK_I32_vi=0xb0800000 (op 1),
 * S_CMPK_EQ_I32_vi=0xb1000000 (op 2), ..., S_ADDK_I32_vi=0xb7000000 (op 0xe),
 * S_MULK_I32_vi=0xb7800000 (op 0xf); 全部 16 项在
 * runs/scratch/gpucomp-align/exports/instbits.tsv 已核对。模拟验证:
 * decode_SOPK(op=0x0e, sdst=5, imm=0x1234) = 0x8e123405 (5000 组随机输入
 * 与闭式公式 100% 一致)。oracle 语料中无 SOPK 发射样本 (grep 全空), 故此
 * 编码器为纯 additive, 尚无调用点。 */
int lg1xx_enc_sopk(uint32_t *out, lg1xx_sopk_op op, uint16_t imm16,
                   const char *sdst)
{
    uint8_t sd;
    if (parse_reg(sdst, &sd) != 0)
        return -1;
    out[0] = 0x80000000u | (((uint32_t)op & 0x1Fu) << 24) |
             ((uint32_t)imm16 << 8) | ((uint32_t)sd & 0x7Fu);
    return 1;
}

int lg1xx_enc_vop1(uint32_t *out, lg1xx_vop1_op op, lg1xx_operand src0,
                   const char *vdst)
{
    uint8_t f0, vd;
    uint32_t lit0;
    int has0;
    if (resolve_operand(src0, &f0, &lit0, &has0) != 0 || parse_reg(vdst, &vd) != 0)
        return -1;
    /* byte3 = 0xD8 | src0_is_VGPR (ISA映射表补全.md:40; v_not_b32 v2,v2 =
     * d92b0202, 0xd9 = src0 是 VGPR).  Same rule as VOP2/VOP3/VOPC.
     *
     * 32-bit src0 literal IS legal in VOP1 (corrects the old "VOP1 无字面量"
     * guard): closed_ops.json exp_param1 emits `v_mov_b32_e32 v1, 3.0` =
     * d801ff01 40400000 (src0 field 0xFF + trailing literal word), and the
     * Python reference tools/isa/lg1xx_asm.py::enc_vop1 appends it.  A literal
     * forces src0_is_VGPR=0 (0xD8), exactly as in the sample. */
    out[0] = ((0xD8u | (operand_is_vgpr(src0) ? 1u : 0u)) << 24) |
             ((uint32_t)op << 16) | ((uint32_t)f0 << 8) | (uint32_t)vd;
    if (has0)
        out[1] = lit0;
    return has0 ? 2 : 1;
}

int lg1xx_enc_vop2(uint32_t *out, lg1xx_vop2_op op, lg1xx_operand src0,
                   lg1xx_operand src1, const char *vdst)
{
    uint8_t f0, f1, vd;
    uint32_t lit[2];
    int has[2];
    uint8_t prefix = (uint8_t)op | (operand_is_vgpr(src0) ? 1u : 0u);
    if (resolve_operand(src0, &f0, &lit[0], &has[0]) != 0 ||
        resolve_operand(src1, &f1, &lit[1], &has[1]) != 0 ||
        parse_reg(vdst, &vd) != 0)
        return -1;
    /* 32-bit src0 literal IS legal in VOP2 (corrects the old "VOP2 无字面量"
     * guard): closed_ops.json op_fneg_vgpr emits `v_xor_b32_e32 v0,
     * 0x80000000, v0` = word0 2a00ff00 (src0 field 0xFF) + literal 80000000.
     * The Python reference lg1xx_asm.py::enc_vop2 appends literal words in
     * operand order (src0 then src1); mirror it byte-for-byte. */
    out[0] = ((uint32_t)prefix << 24) | ((uint32_t)f1 << 16) | ((uint32_t)f0 << 8) |
             (uint32_t)vd;
    return 1 + emit_src_literals(out + 1, 2, lit, has);
}

int lg1xx_enc_vop3_mod(uint32_t *out, lg1xx_vop3_op op, lg1xx_operand src0,
                       lg1xx_operand src1, lg1xx_operand src2, const char *vdst,
                       uint32_t mods)
{
    uint8_t f0, f1, f2, vd;
    uint32_t lit[3];
    int has[3];
    uint16_t op16 = (uint16_t)op;
    /* word0[8:0] = 三个 (VGPR,ABS,NEG) 三元组 (布局定谳见 lg1xx_encoder.h):
     *   bit0 src0 VGPR  bit1 |src0|  bit2 -src0
     *   bit3 src1 VGPR  bit4 |src1|  bit5 -src1
     *   bit6 src2 VGPR  bit7 |src2|  bit8 -src2                              */
    uint32_t flags = (operand_is_vgpr(src0) ? 1u : 0u) |
                     (operand_is_vgpr(src1) ? 8u : 0u) |
                     (operand_is_vgpr(src2) ? 0x40u : 0u); /* src2 bit6 (R4) */
    if (mods & LG1XX_VOP3_MOD_SRC0_ABS) flags |= 0x002u;
    if (mods & LG1XX_VOP3_MOD_SRC0_NEG) flags |= 0x004u;
    if (mods & LG1XX_VOP3_MOD_SRC1_ABS) flags |= 0x010u;
    if (mods & LG1XX_VOP3_MOD_SRC1_NEG) flags |= 0x020u;
    if (mods & LG1XX_VOP3_MOD_SRC2_ABS) flags |= 0x080u;
    if (mods & LG1XX_VOP3_MOD_SRC2_NEG) flags |= 0x100u;

    if (resolve_operand(src0, &f0, &lit[0], &has[0]) != 0 ||
        resolve_operand(src1, &f1, &lit[1], &has[1]) != 0 ||
        resolve_operand(src2, &f2, &lit[2], &has[2]) != 0 ||
        parse_reg(vdst, &vd) != 0)
        return -1;
    if (has[0] || has[1] || has[2])
        return -1;   /* VOP3 无 32 位字面量 (仅 SOP1/SOP2 合法) */

    /* 全部 64 个 LG1XX_VOP3_* 常量低 3 位为 0 (0x10B8 仅 bit3=CLAMP), 故
     * `op16 & 0xFFF8` 对无修饰符调用逐位不变; 掩掉低 3 位后 9 位 modifier 域
     * 独占 word0[8:0] —— 否则 bit8 (NEG(src2)) 会与 op16 bit0 别名。 */
    out[0] = (0xE8u << 24) | ((uint32_t)(op16 & 0xFFF8u) << 8) |
             (flags & 0x1FFu);
    out[1] = ((uint32_t)vd << 24) | ((uint32_t)f2 << 16) | ((uint32_t)f1 << 8) |
             (uint32_t)f0;
    return 2 + emit_src_literals(out + 2, 3, lit, has);
}

/* 历史入口: 无源修饰符, 逐字节不变。需要 |x| / -x 的调用点用
 * lg1xx_enc_vop3_mod()。 */
int lg1xx_enc_vop3(uint32_t *out, lg1xx_vop3_op op, lg1xx_operand src0,
                   lg1xx_operand src1, lg1xx_operand src2, const char *vdst)
{
    return lg1xx_enc_vop3_mod(out, op, src0, src1, src2, vdst, 0u);
}

int lg1xx_enc_vopc(uint32_t *out, lg1xx_vopc_domain domain,
                   lg1xx_vopc_cond cond, int is_unsigned,
                   lg1xx_operand src0, lg1xx_operand src1, const char *sdst)
{
    uint8_t f0, f1, sd;
    uint32_t lit[2];
    int has[2];
    uint8_t cc = (uint8_t)((unsigned)cond | (is_unsigned ? 8u : 0u));
    uint8_t flags = (operand_is_vgpr(src0) ? 1u : 0u) |
                    (operand_is_vgpr(src1) ? 8u : 0u);

    if (resolve_operand(src0, &f0, &lit[0], &has[0]) != 0 ||
        resolve_operand(src1, &f1, &lit[1], &has[1]) != 0 ||
        parse_reg(sdst, &sd) != 0)
        return -1;
    if (has[0] || has[1])
        return -1;   /* VOPC 无 32 位字面量 (仅 SOP1/SOP2 合法) */

    /* word0 byte2 = comparison domain group: f32=0x04 / i32,u32=0x0C.
     * (P0 fix: was hardcoded 0x0C, which mis-encoded float compares as int.) */
    out[0] = (0xE8u << 24) | ((uint32_t)domain << 16) | ((uint32_t)(cc << 4) << 8) |
             (uint32_t)flags;
    out[1] = ((uint32_t)sd << 24) | ((uint32_t)f1 << 8) | (uint32_t)f0;
    return 2 + emit_src_literals(out + 2, 2, lit, has);
}

int lg1xx_enc_exp(uint32_t *out, uint8_t tgt, uint8_t en, uint8_t done, uint8_t vm,
                  const char *s0, const char *s1, const char *s2, const char *s3)
{
    uint8_t f0, f1, f2, f3;
    if (parse_reg(s0, &f0) != 0 || parse_reg(s1, &f1) != 0 ||
        parse_reg(s2, &f2) != 0 || parse_reg(s3, &f3) != 0)
        return -1;
    /* word0 = 0xF0000000 | (tgt<<4) | (done<<11) | (vm<<12) | en.
     *
     * done/vm are the EXP end-of-program markers; the closed-source runtime
     * captures (h13/h14, lg1xx_context.c draw1 shaders) pin them by target:
     *   VS pos0   (tgt=12) -> done=1 vm=0  => 0xf00008cf
     *   VS param0 (tgt=32) -> done=0 vm=0  => 0xf000020f
     *   FS mrt0   (tgt=0)  -> done=1 vm=1  => 0xf000180f
     * done=0 leaves the wave un-terminated and rasterizes zero fragments, so a
     * compiled shader's final export MUST set the bit (P0b §5.2). */
    out[0] = 0xF0000000u | (((uint32_t)tgt & 0x3Fu) << 4) |
             (((uint32_t)done & 1u) << 11) | (((uint32_t)vm & 1u) << 12) |
             ((uint32_t)en & 0xFu);
    out[1] = ((uint32_t)f3 << 24) | ((uint32_t)f2 << 16) | ((uint32_t)f1 << 8) |
             (uint32_t)f0;
    return 2;
}

int lg1xx_enc_mubuf_ex(uint32_t *out, lg1xx_mubuf_op op, const char *vdata,
                       const char *srsrc, const char *soffset, uint16_t offset,
                       unsigned addr_mode, lg1xx_operand vaddr)
{
    uint8_t vd, sr, va, so = 0x80;   /* 0x80 = 内联常量 0 (soffset 域) */
    if (parse_reg(vdata, &vd) != 0 || parse_reg(srsrc, &sr) != 0)
        return -1;
    if (soffset != NULL && parse_reg(soffset, &so) != 0)
        return -1;
    /* word1[7:0] = VADDR (取址索引 VGPR), 非 soffset 立即数 —— 闭源三样本
     * byte0 = 0/2/4/7 = RA 分配的索引 VGPR (v_add 目标), HW 在 dispatch 期读它。
     * 故只接受 REG; 不接受 IMM (避免「imm 值恰好等于 VGPR 号」的巧合语义)。
     * word1[31:24] = SOFFSET SGPR 域 (GCN MUBUF); 0x80 = 内联常量 0。 */
    if (vaddr.kind != LG1XX_OP_REG || parse_reg(vaddr.u.reg, &va) != 0)
        return -1;
    /* word0[23:16] 是寻址模式, 不是分量数标志, 低 4 位也不是常数 0:
     *   word0 = 0xF8000000 | idxen<<21 | offen<<20 | offset[11:0]<<8 | opcode
     * 定谳来源 (本子代理, 2026-09-12):
     *  1) 闭源 libloong-gpucomp.so.1 的 decode_MUBUF @0x1a4b6b8 逐指令模拟
     *     (runs/scratch/gpucomp-patches/la_emu.py): 内部 w[13]=idxen,
     *     w[12]=offen, w[11:0]=12 位字节 offset, w[24:18]=opcode -> final
     *     0xF8|idxen<<21|offen<<20|offset<<8|op; word1 内部 [7:0]=vaddr,
     *     [15:8]=vdata, [20:16]=srsrc>>2, [31:24]=soffset。
     *  2) 闭源编译器发射字节 (.s 与其 ELF .bin 的 .text 逐 dword 配对; 偏移为该
     *     指令 word0 在 .text 中的字节偏移):
     *       buffer_load_format_xyzw, s[4:7]:
     *         OFFSET `off`= 0xf8000003  RD/isa-corpus/mem_fload_format_xyzw.s +0x010
     *         OFFEN        = 0xf8100003  winsurf-mark/oracle/out/C1_kernel_chain_wait.s +0x024
     *         IDXEN        = 0xf8200003  closed-llvm-fetch/out/K1_a12_b0_c0_d0.s +0x014
     *         BOTHEN       = 0xf8300003  o4c/oracle_out/A2_vs_3srd_mubuf.s +0x0bc
     *       buffer_load_dword offset:260 = 0xf8010414  RD/a582-mubuf/ld_b260.s +0x010
     *       buffer_store_dword idxen offset:256 = 0xf821001c  RD/a582-mubuf/st_aidx_b256.s +0x028
     *     (byte2 低 4 位 = offset[11:8]; 分量数完全由 opcode word0[6:0] 决定。)
     *  3) 真机/运行时捕获: runs/drm-capture/textured_closed/vs_text.bin +0x1c =
     *     0xf8200001 0x80000000 (format_xy, IDXEN, offset 0, soffset 内联 0);
     *     扫描 542 份闭源运行时 VS/FS 捕获 (T-VTF/T-G9 captured_v2/**、
     *     m2b/closed_golden/**、T-F-golden/**) 中全部 format_x (7 处) /
     *     format_xy (100 处) / format_xyzw (411 处) 均为 byte2=0x20 / offset=0 /
     *     soffset=0x80。
     * ⇒ 旧注释「word0[23:16] 是分量数标志 / format 恒 0x20」不成立; 该位是
     *   IDXEN, 旧结论的 0x20 恰好等于 IDXEN 而非分量数。 */
    out[0] = 0xF8000000u |
             ((addr_mode & LG1XX_MUBUF_IDXEN) ? (1u << 21) : 0u) |
             ((addr_mode & LG1XX_MUBUF_OFFEN) ? (1u << 20) : 0u) |
             (((uint32_t)offset & 0xFFFu) << 8) | (uint32_t)op;
    out[1] = ((uint32_t)so << 24) | ((uint32_t)sr << 16) |
             ((uint32_t)vd << 8) | (uint32_t)va;
    return 2;
}

/* 历史入口: 逐字节保持旧输出 —— format 载入/存储 (op 0x00-0x07) 用 IDXEN
 * (闭源运行时捕获 0xf8200001/0xf8200003 定谳), 其余 (dword/atomic) 用纯
 * OFFSET (闭源离线编译器 `buffer_load_dword v0, off, s[4:7], s2` = 0xf8000014),
 * soffset 固定为内联常量 0 (0x80), 且只接受 8 位 offset。需要 OFFEN/OFFSET/
 * BOTHEN、offset>255 或显式 soffset 的调用点改用 lg1xx_enc_mubuf_ex()。 */
int lg1xx_enc_mubuf(uint32_t *out, lg1xx_mubuf_op op, const char *vdata,
                    const char *srsrc, uint8_t offset, lg1xx_operand vaddr)
{
    unsigned mode = ((uint32_t)op <= (uint32_t)LG1XX_MUBUF_STORE_FORMAT_XYZW)
                    ? LG1XX_MUBUF_IDXEN : 0u;
    return lg1xx_enc_mubuf_ex(out, op, vdata, srsrc, NULL, offset, mode, vaddr);
}

/* ------------------------------------------------------------------ */
/* MTBUF (typed buffer, 2 words) -- P4a literal port                   */
/* ------------------------------------------------------------------ */

/* P4a: every shift/mask below is carried 1:1 from the closed
 * `LoongGPUComp_decode_MTBUF` @0x1a4b738 (refs/closed/libloong-gpucomp.so.1);
 * each line cites the closed instruction address it came from. Nothing is
 * merged, re-associated, re-derived, or "simplified".
 *
 * Internal operand words (the closed emitter's MCInst layout):
 *   w [11:0]=offset  [12]=OFFEN  [13]=IDXEN  [17:15]=op  [22:19]=dfmt  [25:23]=nfmt
 *   w1[7:0]=vaddr   [15:8]=vdata [20:16]=srsrc>>2        [31:24]=soffset
 *
 * PROVEN (closed compiler's own InstBits, all 32 `TBUFFER_*_vi` templates):
 *   TBUFFER_LOAD_FORMAT_X_OFFSET_vi     0xe8000000 -> op=0
 *   TBUFFER_LOAD_FORMAT_XY_OFFSET_vi    0xe8008000 -> op=1  (w[15])
 *   TBUFFER_LOAD_FORMAT_XYZ_OFFSET_vi   0xe8010000 -> op=2  (w[16])
 *   TBUFFER_LOAD_FORMAT_XYZW_OFFSET_vi  0xe8018000 -> op=3  (w[15]+w[16])
 *   TBUFFER_STORE_FORMAT_X_BOTHEN_vi    0xe8023000 -> op=4  (w[17]) + OFFEN w[12] + IDXEN w[13]
 *   ....OFFEN adds 0x1000 (w[12]), IDXEN adds 0x2000 (w[13]), BOTHEN both.
 * The 0xE8.. bits 31:26 are NOT read by the closed expression (checked bit by
 * bit) -> they are LLVM-side placeholders, not fork hardware bits.
 * dfmt/nfmt: width-matched to the only free read fields (w[22:19] is 4 bits ->
 * dfmt, w[25:23] is 3 bits -> nfmt). No closed TBUFFER .bin exists in the
 * corpus (`grep -rli tbuffer --include=*.s` = 0 hits) to pin these two
 * independently -- they are INFERRED, and per P4a are left as the closed
 * expression reads them rather than guessed further.
 *
 * Env-gated arm (P4a): default OFF -> returns -1, so the default path stays
 * byte-identical. Set LG1XX_MTBUF=1 to arm. */
int lg1xx_enc_mtbuf(uint32_t *out, lg1xx_mtbuf_op op, uint8_t dfmt, uint8_t nfmt,
                    const char *vdata, const char *srsrc, const char *soffset,
                    uint16_t offset, unsigned addr_mode, lg1xx_operand vaddr)
{
    uint8_t vd, sr, va, so = 0x80;          /* 0x80 = 内联常量 0 (soffset 域) */
    uint32_t t0, t1, t2, t3, t4, t5, t6, t7, t8, w, w1;
    const char *en = getenv("LG1XX_MTBUF");  /* P4a gate, default off */

    if (en == NULL || en[0] != '1')
        return -1;
    if (parse_reg(vdata, &vd) != 0 || parse_reg(srsrc, &sr) != 0)
        return -1;
    if (soffset != NULL && parse_reg(soffset, &so) != 0)
        return -1;
    if (vaddr.kind != LG1XX_OP_REG || parse_reg(vaddr.u.reg, &va) != 0)
        return -1;

    w = ((uint32_t)(op & 0x7u) << 15) |                       /* internal op   [17:15] */
        ((uint32_t)(dfmt & 0xFu) << 19) |                     /* internal dfmt [22:19] */
        ((uint32_t)(nfmt & 0x7u) << 23) |                     /* internal nfmt [25:23] */
        ((addr_mode & LG1XX_MUBUF_OFFEN) ? (1u << 12) : 0u) |
        ((addr_mode & LG1XX_MUBUF_IDXEN) ? (1u << 13) : 0u) |
        ((uint32_t)offset & 0xFFFu);
    w1 = ((uint32_t)so << 24) |
         ((uint32_t)((sr >> 2) & 0x1Fu) << 16) |
         ((uint32_t)vd << 8) | (uint32_t)va;

    /* ---- LoongGPUComp_decode_MTBUF @0x1a4b738, verbatim ---- */
    t1 = w;                                    /* 1a4b738 move    t1,a0                */
    t8 = 255u << 12; t8 |= 0xf00u;             /* 1a4b73c lu12i.w t8,255 ; 1a4b740 ori t8,t8,0xf00 -> 0xFFF00 */
    t0 = t1 << 8;                              /* 1a4b744 slli.w  t0,t1,0x8            */
    t3 = t1 << 9;                              /* 1a4b748 slli.w  t3,t1,0x9            */
    t7 = t1 >> 0x13;                           /* 1a4b74c srli.w  t7,t1,0x13           */
    t4 = t1 << 0xd;                            /* 1a4b750 slli.w  t4,t1,0xd            */
    t0 = t0 & t8;                              /* 1a4b754 and     t0,t0,t8             */
    t3 = t3 >> 0x1c;                           /* 1a4b758 srli.w  t3,t3,0x1c           */
    t7 = t7 & 0x70u;                           /* 1a4b75c andi    t7,t7,0x70           */
    t0 = t0 | t3;                              /* 1a4b760 or      t0,t0,t3             */
    t4 = t4 >> 0x1c;                           /* 1a4b764 srli.w  t4,t4,0x1c           */
    t3 = t1 << 0x12;                           /* 1a4b768 slli.w  t3,t1,0x12           */
    t4 = t4 << 0x16;                           /* 1a4b76c slli.w  t4,t4,0x16           */
    t0 = t0 | t7;                              /* 1a4b770 or      t0,t0,t7             */
    t1 = t1 << 0x13;                           /* 1a4b774 slli.w  t1,t1,0x13           */
    t3 = t3 >> 0x1f;                           /* 1a4b778 srli.w  t3,t3,0x1f           */
    t2 = w1;                                   /* 1a4b77c move    t2,a1                */
    t0 = t0 | t4;                              /* 1a4b780 or      t0,t0,t4             */
    t3 = t3 << 0x15;                           /* 1a4b784 slli.w  t3,t3,0x15           */
    t5 = 15u << 12;                            /* 1a4b788 lu12i.w t5,15                */
    t1 = t1 >> 0x1f;                           /* 1a4b78c srli.w  t1,t1,0x1f           */
    w1 = w1 << 0xb;                            /* 1a4b790 slli.w  a1,a1,0xb            */
    t1 = t1 << 0x14;                           /* 1a4b794 slli.w  t1,t1,0x14           */
    t0 = t0 | t3;                              /* 1a4b798 or      t0,t0,t3             */
    t5 = t5 | 0xf00u;                          /* 1a4b79c ori     t5,t5,0xf00 -> 0xFF00 */
    w1 = w1 >> 0x1b;                           /* 1a4b7a0 srli.w  a1,a1,0x1b           */
    t5 = t2 & t5;                              /* 1a4b7a4 and     t5,t2,t5             */
    t6 = (uint32_t)0xFC000000;                 /* 1a4b7a8 lu12i.w t6,-16384 -> 0xFC000000 */
    t0 = t0 | t1;                              /* 1a4b7ac or      t0,t0,t1             */
    w1 = w1 << 0x12;                           /* 1a4b7b0 slli.w  a1,a1,0x12           */
    w1 = w1 | t5;                              /* 1a4b7b4 or      a1,a1,t5             */
    t2 = t2 & ~(uint32_t)0x00FFFF00;           /* 1a4b7b8 bstrins.d t2,zero,0x17,0x8 (clear [23:8]) */
    t0 = t0 | t6;                              /* 1a4b7bc or      t0,t0,t6             */
    w1 = w1 | t2;                              /* 1a4b7c4 or      a1,a1,t2             */
    out[0] = t0;                               /* 1a4b7c8 bstrins.d a0,t0,0x1f,0x0    */
    out[1] = w1;                               /* 1a4b7cc bstrins.d a0,a1,0x3f,0x20   */
    return 2;
}

/* ------------------------------------------------------------------ */
/* VINTRP (vertex-attribute interpolation, 1 word)                     */
/* ------------------------------------------------------------------ */

/* Shared encoder.  subop (word[25:24]): 0=p1(0xDC) 1=p2(0xDD) 2=mov(0xDE)
 * 3=reserved(0xDF).  attr[23:18] chan[17:16] slot[15:8] vdst[7:0] (R3-c). */
static int lg1xx_enc_vintrp(uint32_t *out, uint8_t subop, uint8_t attr,
                            uint8_t chan, uint8_t slot, const char *vdst)
{
    uint8_t vd;
    if (parse_reg(vdst, &vd) != 0)
        return -1;
    out[0] = (0xDCu << 24) | ((uint32_t)(subop & 0x3u) << 24) |
             ((uint32_t)(attr & 0x3Fu) << 18) | ((uint32_t)(chan & 0x3u) << 16) |
             ((uint32_t)(slot & 0xFFu) << 8) | (uint32_t)vd;
    return 1;
}

/* p1: subop 0 -> prefix 0xDC.  真机定谳: 闭源 fs_text.bin 0xdc000002 /
 * 0xdc010003 重心插值 (I 坐标), 闭源纹理draw捕获对拍子代理报告 §5.1. */
int lg1xx_enc_interp_p1(uint32_t *out, uint8_t attr, uint8_t chan,
                        const char *vdst, uint8_t slot)
{
    return lg1xx_enc_vintrp(out, 0u, attr, chan, slot, vdst);
}

/* p2: subop 1 -> prefix 0xDD.  真机定谳: 闭源 fs_text.bin 0xdd000102 /
 * 0xdd010103 重心插值 (J 坐标, 累加). */
int lg1xx_enc_interp_p2(uint32_t *out, uint8_t attr, uint8_t chan,
                        const char *vdst, uint8_t slot)
{
    return lg1xx_enc_vintrp(out, 1u, attr, chan, slot, vdst);
}

/* mov: subop 2 -> prefix 0xDE.  gpucomp byte-exact (de000002 / de0c0001 /
 * de0c0101 / de0c0201 / de0d0001). */
int lg1xx_enc_interp_mov(uint32_t *out, uint8_t attr, uint8_t chan,
                         const char *vdst, uint8_t slot)
{
    return lg1xx_enc_vintrp(out, 2u, attr, chan, slot, vdst);
}

/* ------------------------------------------------------------------ */
/* MIMG (texture/image, 2 words) -- STUB                               */
/* ------------------------------------------------------------------ */

int lg1xx_enc_mimg(uint32_t *out, uint8_t opcode, uint8_t dmask, uint8_t unorm,
                   uint8_t r128, uint8_t d16, const char *vaddr,
                   const char *vdata, const char *srsrc, const char *ssamp)
{
    uint8_t va, vd, sr, ss;
    if (parse_reg(vaddr, &va) != 0 || parse_reg(vdata, &vd) != 0 ||
        parse_reg(srsrc, &sr) != 0 || parse_reg(ssamp, &ss) != 0)
        return -1;
    /* `d16` 参数仅为兼容旧调用点（tools/isa/t4/test_vintrp_mimg.c，本子代理越界
     * 不可改）而保留，恒忽略：K 定谳 §3.2 证明本 fork 的 MIMG 编码无独立 d16 位，
     * 旧代码把 d16 放 word0 bit24 实为误占 opcode bit6。 */
    (void)d16;
    /* word0: [31:24]=0xF4 | opcode_bit6   [23:18]=opcode[5:0]（7-bit opcode）
     *        [5]=r128  [3]=unorm  [11:8]=dmask.
     * 布局 fork-decoder bit-flip 定谳（K §2.2）：GCN 8-bit opcode 砍掉恒 0 的
     * bit25，压成 [24:18]，bit6 落 word0 bit24；opcode 数值取 GCN SI 列
     * (image_sample=0x20，待真机 vs VI=0x1b)。
     *
     * GOV-0050 (2026-09-12): the two 1-bit flags are hw w0[3]=unorm, w0[5]=r128
     * (internal w[12]=unorm, w[15]=r128).  The old `r128<<15 | unorm<<12` placed
     * them on hardware bits the closed encoder never drives.  Proven three ways:
     *   (A) LoongGPUInstPrinter::printInstruction @0x1b76160 operand index runs
     *       printDMask(3)/printUNorm(4)/printR128A16(7) and (4)/(5)/(8) — 8/8 match;
     *   (B) printUNorm @0x1b6f768 -> "unorm" @0x1df8228, printR128A16 @0x1b6f7a0 ->
     *       "a16"@0x1df8230 / "r128"@0x1df8238 (branch on *(STI+200)&0x40);
     *   (C) case-body shapes op4->w[12], op7->w[15] (and op5/op8), and decode_MIMG
     *       @0x1a4b7d8 lands them: 1a4b7f8 `andi $t4,$t4,0x8` (bit3 = w[12]),
     *       1a4b80c `andi $t2,$t2,0x20` (bit5 = w[15]).
     * Byte-neutral today: the only in-tree caller (lg1xx_aco_assembler.cpp:453)
     * passes unorm=0, r128=0.  `_A16` variants do not exist in this library, and
     * glc/slc/tfe/lwe/da are dropped by the converter => do NOT encode them. */
    out[0] = 0xF4000000u |
             ((uint32_t)(opcode & 0x7Fu) << 18) |
             ((uint32_t)(r128 & 1u) << 5) |
             ((uint32_t)(unorm & 1u) << 3) |
             ((uint32_t)(dmask & 0xFu) << 8);
    /* word1: [7:0]=vaddr(coord 基址)  [15:8]=vdata(结果基址)  [22:18]=srsrc>>2(5b)
     * [30:26]=ssamp>>2(5b).  vdata 决定 MIMG 结果写 v<vd>..v<vd+3>: attr3_cube 用
     * vaddr==vdata==v2 (结果 v2..v5, 保留 v0/v1 I/J), m3q 用 vdata=0 (结果 v0..v3)
     * —— 3attr FS 插值病灶 A。
     *
     * MIMG-ADJUDICATE.md (2026-09-12): SRSRC/SSAMP 都是「寄存器号 >> 2」的 5 位域。
     * 定谳 = 闭源 decode_MIMG @0x1a4b7d8 逐指令模拟 + 闭源实发字节
     * (runs/scratch/RD/isa-corpus/tex_sample_2d.bin: image_sample v[22:25], v[26:27],
     *  s[8:15], s[4:7] -> 0xf4800f00 0x0408161a; [22:18]=8>>2=2, [30:26]=4>>2=1)。
     * 旧写 [25:21]=ssamp 差 5 位; srsrc 的 (sr&0x1f)<<16 对 4 对齐号与原式等价, 保留。
     * 另: word0 的两个 1-bit flag 域是 bit3(op5) 与 bit5(op8[0]), 不是旧写的
     * bit12(unorm)/bit15(r128) —— 语料无置位样本、身份未定, 本次只登记不改。 */
    out[1] = ((uint32_t)va & 0xFFu) |
             ((uint32_t)(vd & 0xFFu) << 8) |
             ((uint32_t)((sr >> 2) & 0x1Fu) << 18) |
             ((uint32_t)((ss >> 2) & 0x1Fu) << 26);
    return 2;
}

int lg1xx_enc_ds(uint32_t *out, lg1xx_ds_op op, const char *addr,
                 const char *vdst, const char *data)
{
    uint8_t af, vf = 0, df = 0;
    /* Null-deref guard (found by the exhaustive bit scan, ORACLE-EXHAUSTIVE.md §2.4):
     * with vdst==NULL AND data==NULL the write branch below calls parse_reg(NULL)
     * and SIGSEGVs.  Today that input is unreachable -- the three authoritative
     * call sites in lg1xx_aco_assembler.cpp use exactly one NULL:
     *   ds_read_*      -> (addr, vdst, nullptr)   :380-396
     *   ds_write_b32   -> (addr, nullptr, data)   :400-402
     *   ds_*_rtn_*     -> (addr, vdst, data)      :404-417
     * so the guard is scoped to BOTH-NULL: it removes the crash and is byte-neutral
     * for every existing caller.  ⛔ Do NOT widen this to `||` -- that would return
     * -1 for ds_read/ds_write and emit nothing. */
    if (vdst == NULL && data == NULL) {
        static int warned = 0;                 /* optional one-shot diagnostic */
        if (!warned && getenv("LG1XX_ENC_DIAG")) {
            warned = 1;
            fprintf(stderr, "lg1xx_enc_ds: both vdst and data are NULL (op=%d)\n", (int)op);
        }
        return -1;
    }
    if (parse_reg(addr, &af) != 0)
        return -1;
    out[0] = (0xE4u << 24) | (uint32_t)op;
    if (vdst == NULL) {                     /* write: data<<8 | addr */
        if (parse_reg(data, &df) != 0)
            return -1;
        out[1] = ((uint32_t)df << 8) | af;
    } else if (data == NULL) {              /* read: vdst<<24 | addr */
        if (parse_reg(vdst, &vf) != 0)
            return -1;
        out[1] = ((uint32_t)vf << 24) | af;
    } else {                                /* atomic rtn: vdst<<24|data<<8|addr */
        if (parse_reg(vdst, &vf) != 0 || parse_reg(data, &df) != 0)
            return -1;
        out[1] = ((uint32_t)vf << 24) | ((uint32_t)df << 8) | af;
    }
    return 2;
}
