/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx (Loongson LG100/LG110) shader-ISA encoder -- C11 port.
 *
 * Byte-exact port of tools/isa/lg1xx_asm.py's enc_* functions, with the full
 * opcode tables taken from tools/isa/lg1xx_opmap.py.  See those files and
 * docs/ISA参考.md §2-§4 for the reverse-engineering notes.
 *
 * Conventions (all fields little-endian, byte3=[31:24] .. byte0=[7:0]):
 *   SOPP  : [31:24]=0xE0  [23:8]=imm16       [7:0]=op
 *   SMEM  : [31:24]=0xC9  [23:16]=sdst [15:8]=sbase [7:0]=op  (+ imm word)
 *   SOP1  : [31:24]=0xD4  [23:16]=op  [15:8]=src0 [7:0]=sdst  (+ imm if literal)
 *   SOP2  : [31:24]=prefix [23:16]=src1 [15:8]=src0 [7:0]=sdst; bit7 of sdst = variant
 *   SOPC  : [31:24]=0xC0  [23:16]=src1 [15:8]=src0 [7:0]=op
 *   VOP1  : [31:24]=0xD8|src0_is_VGPR  [23:16]=op  [15:8]=src0 [7:0]=vdst
 *           (+ imm if literal; 0xD9 when src0 is a VGPR, e.g. v_not_b32 v2,v2)
 *   VOP2  : [31:24]=prefix [23:16]=src1 [15:8]=src0 [7:0]=vdst; prefix LSB = src0 is VGPR
 *   VOP3  : word0=[31:24]=0xE8 [23:16]=op_hi [15:8]=op_lo [7:0]=flags
 *           word1=[31:24]=vdst [23:16]=src2 [15:8]=src1 [7:0]=src0  (2 words)
 *   VOPC  : word0=[31:24]=0xE8 [23:16]=domain [15:8]=CC<<4 [7:0]=flags
 *           domain(group): f32=0x04 / i32=0x0C / u32=0x0C (u32 = +8 CC via
 *           is_unsigned, NOT GCN's distinct u32 group 0x0D)
 *           word1=[31:24]=sdst(pair) [23:16]=0 [15:8]=src1 [7:0]=src0 (2 words)
 *   EXP   : word0=0xF0000000|(tgt<<4)|(done<<11)|(vm<<12)|en ; word1=src3|src2|src1|src0
 *   MUBUF : word0=0xF8000000|idxen<<21|offen<<20|(offset<<8)|op ;
 *           word1=(soffset<<24)|(srsrc<<16)|(vdata<<8)|vaddr  (soffset 0x80 = inline 0)
 *   VINTRP: [31:26]=110111b [25:24]=subop(p1=00/p2=01/mov=10)
 *           [23:18]=attr(6b) [17:16]=chan(x=0/y=1/z=2/w=3)
 *           [15:8]=slot(0=p10/1=p20/2=p0) [7:0]=vdst
 *   MIMG  : word0=[31:24]=0xF4|opcode_bit6 [23:18]=opcode[5:0] (7-bit opcode)
 *           [15]=r128 [12]=unorm [11:8]=dmask
 *           word1=[15:0]=vdata [20:16]=srsrc [25:21]=ssamp
 *
 * Operand field (8 bits): 0x00-0x66 = register; 0x80..0xC0 = inline int 0..64;
 * 0xC1..0xD0 = inline -1..-16; 0xF0..0xF7 = inline float (0.5/-0.5/1.0/-1.0/2.0/
 * -2.0/4.0/-4.0); 0xFF = 32-bit literal follows.  Special scalar registers are
 * GCN-verbatim: m0 = 0x7C, vcc = 0x6A, exec = 0x7E, scc = 0xFD (parse_reg).
 *
 * The encoder matches lg1xx_asm.py byte-for-byte on all of its 7 self-test
 * groups (see test_encoder.c).
 */
#ifndef LG1XX_ENCODER_H
#define LG1XX_ENCODER_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* Operands                                                            */
/* ------------------------------------------------------------------ */
typedef enum {
    LG1XX_OP_NONE,  /* unused source slot (field 0, no literal, not VGPR) */
    LG1XX_OP_REG,   /* register name (const char *, e.g. "v0", "s[0:3]", "m0") */
    LG1XX_OP_IMM,   /* integer immediate (int32_t) */
    LG1XX_OP_FIMM,  /* float immediate (float) */
} lg1xx_op_kind;

typedef struct {
    lg1xx_op_kind kind;
    union {
        const char *reg;
        int32_t imm;
        float fimm;
    } u;
} lg1xx_operand;

static inline lg1xx_operand lg1xx_none(void) {
    lg1xx_operand o; o.kind = LG1XX_OP_NONE; o.u.imm = 0; return o;
}
static inline lg1xx_operand lg1xx_reg(const char *r) {
    lg1xx_operand o; o.kind = LG1XX_OP_REG; o.u.reg = r; return o;
}
static inline lg1xx_operand lg1xx_imm(int32_t v) {
    lg1xx_operand o; o.kind = LG1XX_OP_IMM; o.u.imm = v; return o;
}
static inline lg1xx_operand lg1xx_fimm(float v) {
    lg1xx_operand o; o.kind = LG1XX_OP_FIMM; o.u.fimm = v; return o;
}

/* ------------------------------------------------------------------ */
/* Opcode enums (values = the LG1xx-encoded opcode field)              */
/* ------------------------------------------------------------------ */
typedef enum {
    LG1XX_SOPP_NOP = 0x00, LG1XX_SOPP_ENDPGM = 0x01, LG1XX_SOPP_BRANCH = 0x02,
    LG1XX_SOPP_CBRANCH_SCC0 = 0x04, LG1XX_SOPP_CBRANCH_SCC1 = 0x05,
    LG1XX_SOPP_CBRANCH_VCCZ = 0x06, LG1XX_SOPP_CBRANCH_VCCNZ = 0x07,
    LG1XX_SOPP_CBRANCH_EXECZ = 0x08, LG1XX_SOPP_CBRANCH_EXECNZ = 0x09,
    LG1XX_SOPP_BARRIER = 0x0A, LG1XX_SOPP_SETKILL = 0x0B, LG1XX_SOPP_WAITCNT = 0x0C,
    LG1XX_SOPP_SETHALT = 0x0D, LG1XX_SOPP_SLEEP = 0x0E, LG1XX_SOPP_SETPRIO = 0x0F,
    LG1XX_SOPP_SENDMSG = 0x10, LG1XX_SOPP_SENDMSGHALT = 0x11, LG1XX_SOPP_TRAP = 0x12,
    LG1XX_SOPP_ICACHE_INV = 0x13, LG1XX_SOPP_INCPERFLEVEL = 0x14,
    LG1XX_SOPP_DECPERFLEVEL = 0x15,
} lg1xx_sopp_op;

typedef enum {
    LG1XX_SMEM_LOAD_DWORD = 0x00, LG1XX_SMEM_LOAD_DWORDX2 = 0x01,
    LG1XX_SMEM_LOAD_DWORDX4 = 0x02, LG1XX_SMEM_LOAD_DWORDX8 = 0x03,
    LG1XX_SMEM_LOAD_DWORDX16 = 0x04,
    LG1XX_SMEM_BUFFER_LOAD_DWORD = 0x08, LG1XX_SMEM_BUFFER_LOAD_DWORDX2 = 0x09,
    LG1XX_SMEM_BUFFER_LOAD_DWORDX4 = 0x0A, LG1XX_SMEM_BUFFER_LOAD_DWORDX8 = 0x0B,
    LG1XX_SMEM_BUFFER_LOAD_DWORDX16 = 0x0C,
} lg1xx_smem_op;

typedef enum {
    LG1XX_SOP1_MOV_B32 = 0x00, LG1XX_SOP1_MOV_B64 = 0x01,
    LG1XX_SOP1_CMOV_B32 = 0x02, LG1XX_SOP1_CMOV_B64 = 0x03,
    LG1XX_SOP1_NOT_B32 = 0x04, LG1XX_SOP1_NOT_B64 = 0x05,
    LG1XX_SOP1_WQM_B32 = 0x06, LG1XX_SOP1_WQM_B64 = 0x07,
    LG1XX_SOP1_BREV_B32 = 0x08, LG1XX_SOP1_BREV_B64 = 0x09,
    LG1XX_SOP1_BCNT0_I32_B32 = 0x0A, LG1XX_SOP1_BCNT0_I32_B64 = 0x0B,
    LG1XX_SOP1_BCNT1_I32_B32 = 0x0C, LG1XX_SOP1_BCNT1_I32_B64 = 0x0D,
    LG1XX_SOP1_FF0_I32_B32 = 0x0E, LG1XX_SOP1_FF0_I32_B64 = 0x0F,
    LG1XX_SOP1_FF1_I32_B32 = 0x10, LG1XX_SOP1_FF1_I32_B64 = 0x11,
    LG1XX_SOP1_FLBIT_I32_B32 = 0x12, LG1XX_SOP1_FLBIT_I32_B64 = 0x13,
    LG1XX_SOP1_FLBIT_I32 = 0x14, LG1XX_SOP1_FLBIT_I32_I64 = 0x15,
    LG1XX_SOP1_SEXT_I32_I8 = 0x16, LG1XX_SOP1_SEXT_I32_I16 = 0x17,
    LG1XX_SOP1_BITSET0_B32 = 0x18, LG1XX_SOP1_BITSET0_B64 = 0x19,
    LG1XX_SOP1_BITSET1_B32 = 0x1A, LG1XX_SOP1_BITSET1_B64 = 0x1B,
    LG1XX_SOP1_GETPC_B64 = 0x1C, LG1XX_SOP1_SETPC_B64 = 0x1D,
    LG1XX_SOP1_SWAPPC_B64 = 0x1E, LG1XX_SOP1_RFE_B64 = 0x1F,
    LG1XX_SOP1_AND_SAVEEXEC_B64 = 0x21, LG1XX_SOP1_OR_SAVEEXEC_B64 = 0x22,
    LG1XX_SOP1_XOR_SAVEEXEC_B64 = 0x23, LG1XX_SOP1_ANDN2_SAVEEXEC_B64 = 0x24,
    LG1XX_SOP1_ORN2_SAVEEXEC_B64 = 0x25, LG1XX_SOP1_NAND_SAVEEXEC_B64 = 0x26,
    LG1XX_SOP1_NOR_SAVEEXEC_B64 = 0x27, LG1XX_SOP1_XNOR_SAVEEXEC_B64 = 0x28,
    LG1XX_SOP1_QUADMASK_B32 = 0x29, LG1XX_SOP1_QUADMASK_B64 = 0x2A,
    LG1XX_SOP1_MOVRELS_B32 = 0x2B, LG1XX_SOP1_MOVRELS_B64 = 0x2C,
    LG1XX_SOP1_MOVRELD_B32 = 0x2D, LG1XX_SOP1_MOVRELD_B64 = 0x2E,
    LG1XX_SOP1_CBRANCH_JOIN = 0x2F,
    LG1XX_SOP1_ABS_I32 = 0x31,
} lg1xx_sop1_op;

/* SOP2: 9-bit opcode = (prefix<<1)|variant; variant lives in bit7 of sdst. */
typedef enum {
    LG1XX_SOP2_ADD_U32 = 0x140,    /* 0xA0,0 */
    LG1XX_SOP2_SUB_U32 = 0x141,    /* 0xA0,1 */
    LG1XX_SOP2_ADD_I32 = 0x142,    /* 0xA1,0 */
    LG1XX_SOP2_SUB_I32 = 0x143,    /* 0xA1,1 */
    LG1XX_SOP2_ADDC_U32 = 0x144,   /* 0xA2,0 */
    LG1XX_SOP2_SUBB_U32 = 0x145,   /* 0xA2,1 */
    LG1XX_SOP2_MIN_I32 = 0x146,    /* 0xA3,0 */
    LG1XX_SOP2_MIN_U32 = 0x147,    /* 0xA3,1 */
    LG1XX_SOP2_MAX_I32 = 0x148,    /* 0xA4,0 */
    LG1XX_SOP2_MAX_U32 = 0x149,    /* 0xA4,1 */
    LG1XX_SOP2_CSELECT_B32 = 0x14A, /* 0xA5,0 */
    LG1XX_SOP2_CSELECT_B64 = 0x14B, /* 0xA5,1 */
    LG1XX_SOP2_AND_B32 = 0x14C,    /* 0xA6,0 */
    LG1XX_SOP2_AND_B64 = 0x14D,    /* 0xA6,1 */
    LG1XX_SOP2_OR_B32 = 0x14E,     /* 0xA7,0 */
    LG1XX_SOP2_OR_B64 = 0x14F,     /* 0xA7,1 */
    LG1XX_SOP2_XOR_B32 = 0x150,    /* 0xA8,0 */
    LG1XX_SOP2_XOR_B64 = 0x151,    /* 0xA8,1 */
    LG1XX_SOP2_ANDN2_B32 = 0x152,  /* 0xA9,0 */
    LG1XX_SOP2_ANDN2_B64 = 0x153,  /* 0xA9,1 */
    LG1XX_SOP2_ORN2_B32 = 0x154,   /* 0xAA,0 */
    LG1XX_SOP2_ORN2_B64 = 0x155,   /* 0xAA,1 */
    LG1XX_SOP2_NAND_B32 = 0x156,   /* 0xAB,0 */
    LG1XX_SOP2_NAND_B64 = 0x157,   /* 0xAB,1 */
    LG1XX_SOP2_NOR_B32 = 0x158,    /* 0xAC,0 */
    LG1XX_SOP2_NOR_B64 = 0x159,    /* 0xAC,1 */
    LG1XX_SOP2_XNOR_B32 = 0x15A,   /* 0xAD,0 */
    LG1XX_SOP2_XNOR_B64 = 0x15B,   /* 0xAD,1 */
    LG1XX_SOP2_LSHL_B32 = 0x15C,   /* 0xAE,0 */
    LG1XX_SOP2_LSHL_B64 = 0x15D,   /* 0xAE,1 */
    LG1XX_SOP2_LSHR_B32 = 0x15E,   /* 0xAF,0 */
    LG1XX_SOP2_LSHR_B64 = 0x15F,   /* 0xAF,1 */
    LG1XX_SOP2_ASHR_I32 = 0x160,   /* 0xB0,0 */
    LG1XX_SOP2_ASHR_I64 = 0x161,   /* 0xB0,1 */
    LG1XX_SOP2_BFM_B32 = 0x162,    /* 0xB1,0 */
    LG1XX_SOP2_BFM_B64 = 0x163,    /* 0xB1,1 */
    LG1XX_SOP2_MUL_I32 = 0x164,    /* 0xB2,0 */
    LG1XX_SOP2_BFE_U32 = 0x165,    /* 0xB2,1 */
    LG1XX_SOP2_BFE_I32 = 0x166,    /* 0xB3,0 */
    LG1XX_SOP2_BFE_U64 = 0x167,    /* 0xB3,1 */
    LG1XX_SOP2_BFE_I64 = 0x168,    /* 0xB4,0 */
    LG1XX_SOP2_CBRANCH_G_FORK = 0x169, /* 0xB4,1 */
    LG1XX_SOP2_ABSDIFF_I32 = 0x16A, /* 0xB5,0 */
} lg1xx_sop2_op;

typedef enum {
    LG1XX_SOPC_CMP_EQ_I32 = 0x00, LG1XX_SOPC_CMP_LG_I32 = 0x01,
    LG1XX_SOPC_CMP_GT_I32 = 0x02, LG1XX_SOPC_CMP_GE_I32 = 0x03,
    LG1XX_SOPC_CMP_LT_I32 = 0x04, LG1XX_SOPC_CMP_LE_I32 = 0x05,
    LG1XX_SOPC_CMP_EQ_U32 = 0x06, LG1XX_SOPC_CMP_LG_U32 = 0x07,
    LG1XX_SOPC_CMP_GT_U32 = 0x08, LG1XX_SOPC_CMP_GE_U32 = 0x09,
    LG1XX_SOPC_CMP_LT_U32 = 0x0A, LG1XX_SOPC_CMP_LE_U32 = 0x0B,
    LG1XX_SOPC_BITCMP0_B32 = 0x0C, LG1XX_SOPC_BITCMP1_B32 = 0x0D,
    LG1XX_SOPC_BITCMP0_B64 = 0x0E, LG1XX_SOPC_BITCMP1_B64 = 0x0F,
    LG1XX_SOPC_SETVSKIP = 0x10,
} lg1xx_sopc_op;

/* SOPK: 5 位 opcode, 落最终 word0 byte3 (= 0x80|op), sdst 落 byte0 (见
 * lg1xx_encoder.c::lg1xx_enc_sopk 定谳)。数值来自闭源 InstBits *_vi 模板。 */
typedef enum {
    LG1XX_SOPK_MOVK_I32 = 0x00,       /* S_MOVK_I32_vi    0xb0000000 */
    LG1XX_SOPK_CMOVK_I32 = 0x01,      /* S_CMOVK_I32_vi   0xb0800000 */
    LG1XX_SOPK_CMPK_EQ_I32 = 0x02,    /* S_CMPK_EQ_I32_vi 0xb1000000 */
    LG1XX_SOPK_CMPK_LG_I32 = 0x03,    /* S_CMPK_LG_I32_vi 0xb1800000 */
    LG1XX_SOPK_CMPK_GT_I32 = 0x04,    /* S_CMPK_GT_I32_vi 0xb2000000 */
    LG1XX_SOPK_CMPK_GE_I32 = 0x05,    /* S_CMPK_GE_I32_vi 0xb2800000 */
    LG1XX_SOPK_CMPK_LT_I32 = 0x06,    /* S_CMPK_LT_I32_vi 0xb3000000 */
    LG1XX_SOPK_CMPK_LE_I32 = 0x07,    /* S_CMPK_LE_I32_vi 0xb3800000 */
    LG1XX_SOPK_CMPK_EQ_U32 = 0x08,    /* S_CMPK_EQ_U32_vi 0xb4000000 */
    LG1XX_SOPK_CMPK_LG_U32 = 0x09,    /* S_CMPK_LG_U32_vi 0xb4800000 */
    LG1XX_SOPK_CMPK_GT_U32 = 0x0A,    /* S_CMPK_GT_U32_vi 0xb5000000 */
    LG1XX_SOPK_CMPK_GE_U32 = 0x0B,    /* S_CMPK_GE_U32_vi 0xb5800000 */
    LG1XX_SOPK_CMPK_LT_U32 = 0x0C,    /* S_CMPK_LT_U32_vi 0xb6000000 */
    LG1XX_SOPK_CMPK_LE_U32 = 0x0D,    /* S_CMPK_LE_U32_vi 0xb6800000 */
    LG1XX_SOPK_ADDK_I32 = 0x0E,       /* S_ADDK_I32_vi    0xb7000000 */
    LG1XX_SOPK_MULK_I32 = 0x0F,       /* S_MULK_I32_vi    0xb7800000 */
} lg1xx_sopk_op;

typedef enum {
    LG1XX_VOP1_MOV_B32 = 0x01,
    /* v_readfirstlane_b32 (GCN VOP1 0x02, verbatim).  实证 T2: gpucomp
     * MCCodeEmitter byte sample `d9020000`/`d9020101`…（closed_ops.json
     * probes tex_sample_2d/tex_sample_lz_2d；ISA映射表补全.md §6.1 R6 定谳
     * `d9020002`）。byte3=0xD9 表 src0 是 VGPR，op 落 byte2。 */
    LG1XX_VOP1_READFIRSTLANE_B32 = 0x02,
    LG1XX_VOP1_NOT_B32 = 0x2B,
    LG1XX_VOP1_BFREV_B32 = 0x2C,
    LG1XX_VOP1_FFBH_U32 = 0x2D,
    LG1XX_VOP1_FFBL_B32 = 0x2E,
    LG1XX_VOP1_FFBH_I32 = 0x2F,
} lg1xx_vop1_op;

typedef enum {
    /* v_xor_b32 (VOP2 e32; prefix = 2×V | src0_is_VGPR, V=0x15 -> 0x2A/0x2B).
     * 实证 T2: closed_ops.json op_fneg_vgpr 发射 `v_xor_b32_e32 v0,
     * 0x80000000, v0` = word0 `2a00ff00` + 字面量 `80000000`（src0 走 32-bit
     * 字面量，故 prefix 偶 = 0x2A）；rc_fneg_intrinsic 另采 `2a020202`。
     * 闭源用 e32 做 fneg 翻符号位；我方 VOP3 0x1150 已被真机证伪（T0），
     * 故此常量仅供按闭源形态复核，不接入现有发射路径。 */
    LG1XX_VOP2_XOR_B32 = 0x2A,
    LG1XX_VOP2_ADD_U32 = 0x32,
    LG1XX_VOP2_SUB_U32 = 0x34,
    LG1XX_VOP2_SUBREV_U32 = 0x36,
    LG1XX_VOP2_ADDC_U32 = 0x38,
    LG1XX_VOP2_SUBB_U32 = 0x3A,
    LG1XX_VOP2_SUBBREV_U32 = 0x3C,
} lg1xx_vop2_op;

/* VOP3: 16-bit opcode (byte2<<8|byte1 of word0). */
typedef enum {
    LG1XX_VOP3_CNDMASK_B32 = 0x1000,
    LG1XX_VOP3_ADD_F32 = 0x1010,
    LG1XX_VOP3_SUB_F32 = 0x1020,
    LG1XX_VOP3_SUBREV_F32 = 0x1030,
    LG1XX_VOP3_MUL_LEGACY_F32 = 0x1040,
    LG1XX_VOP3_MUL_F32 = 0x1050,
    LG1XX_VOP3_MUL_I32_I24 = 0x1060,
    LG1XX_VOP3_MUL_HI_I32_I24 = 0x1070,
    LG1XX_VOP3_MUL_U32_U24 = 0x1080,
    LG1XX_VOP3_MUL_HI_U32_U24 = 0x1090,
    LG1XX_VOP3_MIN_F32 = 0x10A0,
    /* max。src2 槽必须是 VGPR（flags bit6=1）——2026-09-09 真机回归门 normal
     * FAIL 定谳（attr3_cube_nouniform）：2 源形态（src2 留 None → 编码 s0,
     * bit6=0，`e810b009/08000908`）帧中心 [0,104,0,104]（应 [0,255,0,255]）；
     * 同一 VS 只换 3 源 VGPR 形态（bit6=1，`e810b049/080a0908`）→ MATCH。
     * D4 探针（phase8_d4_med3_ccc04783）把 s0/s1/s2 预先清零，故「src2 不读」
     * 与「src2 读成 s0=0」两假说同解 ⇒ 该结论不成立。
     * ⚠ 历史备注：原标 "v_med3_f32"（3 源中位数语义一律用下方 0x1D60）。 */
    LG1XX_VOP3_MAX_F32 = 0x10B0,
    /* v_max_f32 + clamp/saturate (16-bit opcode = 0x10B0 | 0x8)。 实证 T1:
     * closed_ops.json rc_clamp01 -> word0 `e810b800` word1 `02000202`；闭源
     * 真机 dump ia2attr_x11_f1c/bo_h15_*.bin dw15/17/19/21 `e810b809`
     * （闭源golden语料结构分析-2026-09-09.md §6.1 记为唯一缺口）。
     * R2 2026-09-09 真机探针 phase8_d4_med3_ccc04783 裁决：clamp 位真实生效
     * （A 通道 = clamp(max(0.5,4.0),0,1) = 1.0 → 64）。fsat 走此常量。
     * src2 语义同 0x10B0（必须 VGPR，bit6=1）；isel 填 -inf VGPR。 */
    LG1XX_VOP3_MAX_F32_CLAMP = 0x10B8,
    LG1XX_VOP3_MIN_I32 = 0x10C0,
    LG1XX_VOP3_MAX_I32 = 0x10D0,
    LG1XX_VOP3_MIN_U32 = 0x10E0,
    LG1XX_VOP3_MAX_U32 = 0x10F0,
    LG1XX_VOP3_LSHRREV_B32 = 0x1100,
    LG1XX_VOP3_ASHRREV_I32 = 0x1110,
    LG1XX_VOP3_LSHLREV_B32 = 0x1120,
    LG1XX_VOP3_AND_B32 = 0x1130,
    LG1XX_VOP3_OR_B32 = 0x1140,
    LG1XX_VOP3_XOR_B32 = 0x1150,
    LG1XX_VOP3_MAC_F32 = 0x1160,
    LG1XX_VOP3_MADMK_F32 = 0x1170,
    LG1XX_VOP3_MADAK_F32 = 0x1180,
    LG1XX_VOP3_ADD_U32 = 0x1190,
    LG1XX_VOP3_SUB_U32 = 0x11A0,
    LG1XX_VOP3_SUBREV_U32 = 0x11B0,
    LG1XX_VOP3_ADDC_U32 = 0x11C0,
    LG1XX_VOP3_SUBB_U32 = 0x11D0,
    LG1XX_VOP3_SUBBREV_U32 = 0x11E0,
    LG1XX_VOP3_LDEXP_F32 = 0x2880,           /* R4 gpucomp 实证 (VI 0x288)，修正原 0x11F0 */
    LG1XX_VOP3_CVT_F32_I32 = 0x1450,
    LG1XX_VOP3_CVT_F32_U32 = 0x1460,
    LG1XX_VOP3_CVT_U32_F32 = 0x1470,
    LG1XX_VOP3_CVT_I32_F32 = 0x1480,
    LG1XX_VOP3_CVT_F32_UBYTE0 = 0x1510,   /* GCN VOP1 0x11 */
    LG1XX_VOP3_FRACT_F32 = 0x15B0,
    LG1XX_VOP3_TRUNC_F32 = 0x15C0,
    LG1XX_VOP3_CEIL_F32 = 0x15D0,
    LG1XX_VOP3_RNDNE_F32 = 0x15E0,
    LG1XX_VOP3_FLOOR_F32 = 0x15F0,
    LG1XX_VOP3_EXP_F32 = 0x1600,
    LG1XX_VOP3_LOG_F32 = 0x1610,
    LG1XX_VOP3_RCP_F32 = 0x1620,
    LG1XX_VOP3_RCP_IFLAG_F32 = 0x1630,
    LG1XX_VOP3_RSQ_F32 = 0x1640,
    LG1XX_VOP3_SQRT_F32 = 0x1670,
    LG1XX_VOP3_SIN_F32 = 0x1690,          /* GCN VOP1 0x35 */
    LG1XX_VOP3_COS_F32 = 0x16A0,          /* GCN VOP1 0x36 */
    LG1XX_VOP3_FREXP_EXP_I32_F32 = 0x1730,
    LG1XX_VOP3_FREXP_MANT_F32 = 0x1740,
    LG1XX_VOP3_FMA_F32 = 0x1CB0,
    /* v_med3_f32 (三源中值；GCN VOP3 0x1D6).  实证 T1: closed_ops.json
     * rc_med3 -> word0 `e81d6008` word1 `02800202`（forms sgpr/vgpr/inline_int）；
     * R2 2026-09-09 真机探针 phase8_d4_med3_ccc04783 裁决：B 通道
     * med3(0.5,4.0,2.0) = 2.0 → 128，3 源 med3 可用。
     * R2 已接入发射路径：fmin(a,b) = med3(a,b,-inf)（0x10B0 是 max，
     * 做不了 min；0x10A0 真机证伪）。⚠ 历史备注：0x10B0 原标 med3，
     * 2026-09-09 真机探针 phase8_d4_med3_ccc04783 证伪；0x10B0 的 src2 必须
     * 是 VGPR（bit6=1，见上方 LG1XX_VOP3_MAX_F32 注释）。 */
    LG1XX_VOP3_MED3_F32 = 0x1D60,
    LG1XX_VOP3_MAD_F32 = 0x1C10,           /* M2i 实证 (a*b+c, 非融合) */
    LG1XX_VOP3_MUL_LO_U32 = 0x2850,          /* R4 修正: 原 0x2840 错, lo_u32/lo_i32 共用 0x285 */
    LG1XX_VOP3_MUL_LO_I32 = 0x2850,
    LG1XX_VOP3_MUL_HI_U32 = 0x2860,
    LG1XX_VOP3_MUL_HI_I32 = 0x2870,
    LG1XX_VOP3_BCNT_U32_B32 = 0x28B0,        /* R4 gpucomp 实证 */
    LG1XX_VOP3_BFE_U32 = 0x1C80,             /* h_extract gpucomp 实证 */
    LG1XX_VOP3_BFE_I32 = 0x1C90,             /* h_extract gpucomp 实证 */
    LG1XX_VOP3_ALIGNBIT_B32 = 0x1CE0,        /* R4 gpucomp 实证 */

    /* GOV-0050 F (2026-09-12): opcodes proven from the closed compiler's OWN
     * InstBits + `decode_VOP3 @0x1a4b5c8` (op16 = w[25:15] << 3), NOT from
     * tools/isa/lg1xx_opmap.py.  Script + output: encoder-oracle/prove_vop3_op.py.
     *   V_MBCNT_LO_U32_B32_e64_vi  0xd28c0000 -> op11 0x518 -> 0x28C0
     *   V_MBCNT_HI_U32_B32_e64_vi  0xd28d0000 -> op11 0x51A -> 0x28D0
     * V_MBCNT_LO additionally has TWO independent real closed emitted samples:
     *   (a) runs/scratch/roles/closed-llvm-fetch/out/VOP3_vgpr_plus_sgpr.{s,bin}
     *       `v_mbcnt_lo_u32_b32 v0, s8, v0` -> word0 0xe828c008 word1 0x00000008
     *   (b) runs/scratch/isa-probe/out/v_mbcnt_lo.{s,bin}  (GOV-0057 (1))
     *       `.s` line `v_mbcnt_lo_u32_b32 v0, s2, v0`; .text dwords at 0x120:
     *       0xe828c008 0x00000002.  lg1xx_enc_vop3_mod(out, MBCNT_LO, s2, v0,
     *       none, "v0", 0) returns k=2 with EXACTLY those two words.
     *   Both samples show the field order: word0[3]=1 marks "src1 is VGPR",
     *   word1[7:0]=src0 field, word1[15:8]=src1 field, word1[31:24]=vdst;
     *   neither instruction carries a trailing literal (emit_src_literals -> 0).
     *   V_MBCNT_HI has NO real sample (InstBits+oracle only) => CANDIDATE until
     *   one is captured; it is nevertheless encoded identically (same class). */
    LG1XX_VOP3_MBCNT_LO_U32_B32 = 0x28C0,
    LG1XX_VOP3_MBCNT_HI_U32_B32 = 0x28D0,

    /* V_CVT_PK* family: all PROVEN via InstBits + decode_VOP3 (no real sample):
     *   V_CVT_PKACCUM_U8_F32_e64_vi 0xd1f00000 -> 0x1F00
     *   V_CVT_PKRTZ_F16_F32_e64_vi  0xd2960000 -> 0x2960
     *   V_CVT_PKNORM_I16_F32_e64_vi 0xd2940000 -> 0x2940
     *   V_CVT_PKNORM_U16_F32_e64_vi 0xd2950000 -> 0x2950
     *   V_CVT_PK_I16_I32_e64_vi     0xd2980000 -> 0x2980
     *   V_CVT_PK_U16_U32_e64_vi     0xd2970000 -> 0x2970
     *   V_CVT_PK_U8_F32_vi          0xd1dd0000 -> 0x1DD0 */
    LG1XX_VOP3_CVT_PKACCUM_U8_F32 = 0x1F00,
    LG1XX_VOP3_CVT_PKRTZ_F16_F32  = 0x2960,
    LG1XX_VOP3_CVT_PKNORM_I16_F32 = 0x2940,
    LG1XX_VOP3_CVT_PKNORM_U16_F32 = 0x2950,
    LG1XX_VOP3_CVT_PK_I16_I32     = 0x2980,
    LG1XX_VOP3_CVT_PK_U16_U32     = 0x2970,
    LG1XX_VOP3_CVT_PK_U8_F32      = 0x1DD0,
} lg1xx_vop3_op;

/* VOP3 源修饰符 (ABS/NEG) —— 置入 word0[8:0] 的 9 位域。逐位 PROVEN, 全部来自
 * 闭源编译器自身的发射字节 (.s 与其 ELF .bin 的 .text 逐 dword 配对; 偏移为该
 * 指令 word0 在 .text 中的字节偏移, 可用 corpus_dump.tsv 复核):
 *   bit0 src0 VGPR : v_fma_f32 v0,v0,v1,s2    = 0xe81cb009  L0_fma_plain.s +0x03c
 *   bit1 |src0|    : v_add_f32_e64 v0,|s2|,v0 = 0xe810100a  H3_add_f32_v_s.s +0x01c
 *                    v_fma_f32 v0,|v0|,v1,-s2 = 0xe81cb10b  D2_vop3_fma_clamp.s +0x03c
 *   bit2 -src0     : v_fma_f32 v0,-v0,v1,s2   = 0xe81cb00d  G5_fma_src0_neg.s +0x03c
 *                    v_mad_f32 v4,-v0,v1,v2   = 0xe81c104d  fs_multitemp.s +0x024
 *   bit3 src1 VGPR : v_fma_f32 v0,s2,v0,s2    = 0xe81cb008  alu_fma_f32.s +0x054
 *   bit4 |src1|    : v_fma_f32 v0,v0,|v1|,s2  = 0xe81cb019  G1_fma_src1_abs.s +0x03c
 *                    v_add_f32_e64 v0,s2,|v0| = 0xe8101018  H1_add_f32_src1_abs.s +0x01c
 *   bit5 -src1     : v_fma_f32 v0,v0,-v1,s2   = 0xe81cb029  G2_fma_src1_neg.s +0x03c
 *   bit6 src2 VGPR : v_fma_f32 v0,v0,v1,v2    = 0xe81cb049  vop3_fma_vdst.s +0x084
 *   bit7 |src2|    : v_fma_f32 v0,v0,v1,|s2|  = 0xe81cb089  G3_fma_src2_abs.s +0x03c
 *   bit8 -src2     : v_fma_f32 v0,v0,v1,-s2   = 0xe81cb109  G4_fma_src2_neg.s +0x03c
 * 组合: |v0|,|v1|,|s2| = 0xe81cb09b (G6_fma_all_abs.s +0x03c);
 *       |v1|,|s2|      = 0xe81cb099 (L7_fma_src1abs_src2abs.s +0x03c)。
 * 注: bit8 是 word0 byte1 的 LSB, 故 0xe81cb10b 中 byte1=0xB1 是 -src2 修饰符,
 * 与 v_fma_f32 的 opcode 0x1CB0 无关 (见 proposed-D3 结论)。 */
#define LG1XX_VOP3_MOD_SRC0_ABS (1u << 0)
#define LG1XX_VOP3_MOD_SRC0_NEG (1u << 1)
#define LG1XX_VOP3_MOD_SRC1_ABS (1u << 2)
#define LG1XX_VOP3_MOD_SRC1_NEG (1u << 3)
#define LG1XX_VOP3_MOD_SRC2_ABS (1u << 4)
#define LG1XX_VOP3_MOD_SRC2_NEG (1u << 5)

/* VOPC condition codes (GCN verbatim); unsigned = signed + 8. */
typedef enum {
    LG1XX_VOPC_LT = 1, LG1XX_VOPC_EQ = 2, LG1XX_VOPC_LE = 3,
    LG1XX_VOPC_GT = 4, LG1XX_VOPC_NE = 5, LG1XX_VOPC_GE = 6,
    /* CC 7..0xE (ordered/unordered) are byte-confirmed by closed_ops.json
     * probe `vopc_fcmp_all`; the closed compiler emits them as VOPC e64
     * 0x04X0 (f32) / 0x0CX0 (i32) composites.  lg1xx_enc_vopc already accepts
     * them through `cond` (it only needs a domain + is_unsigned), so these are
     * naming/documentation additions -- no new opcode, no emission change. */
    LG1XX_VOPC_O   = 7,   /* v_cmp_o_f32   0x0470 */
    LG1XX_VOPC_U   = 8,   /* v_cmp_u_f32   0x0480 */
    LG1XX_VOPC_NGE = 9,   /* v_cmp_nge_f32 0x0490 */
    LG1XX_VOPC_NLG = 10,  /* v_cmp_nlg_f32 0x04a0 */
    LG1XX_VOPC_NGT = 11,  /* v_cmp_ngt_f32 0x04b0 */
    LG1XX_VOPC_NLE = 12,  /* v_cmp_nle_f32 0x04c0 */
    LG1XX_VOPC_NEQ = 13,  /* v_cmp_neq_f32 0x04d0 */
    LG1XX_VOPC_NLT = 14,  /* v_cmp_nlt_f32 0x04e0 */
} lg1xx_vopc_cond;

/* VOPC comparison domain -> word0 byte2 group.  M2i §3.2/§6.1 empirical:
 * f32 = 0x04 (e8041001 v_cmp_lt_f32), i32 = 0x0C, u32 = 0x0C (e80ca001
 * v_cmp_eq_u32).  u32 keeps +8 CC via is_unsigned -- LG1xx does NOT use GCN's
 * distinct u32 group 0x0D for the V_CMP_* forms.
 * (Corrects ISA参考 §4.8「恒 0x0C」整数-only 结论.) */
typedef enum {
    LG1XX_VOPC_DOMAIN_F32 = 0x04,
    LG1XX_VOPC_DOMAIN_I32 = 0x0C,
    LG1XX_VOPC_DOMAIN_U32 = 0x0C,
    /* V_CMPX_* (EXEC-masking) e64 forms use group+1 (VERIFY2 2026-09-12, from
     * the closed compiler's own InstBits: V_CMPX_EQ_F32_e64_vi 0xD0520000 ->
     * final 0xE805...., V_CMPX_EQ_I32_e64_vi 0xD0D20000 -> 0xE80D....,
     * V_CMPX_EQ_U32_e64_vi 0xD0DA0000 -> 0xE80D.... with CC = i32 CC + 8). */
    LG1XX_VOPC_DOMAIN_F32_CMPX = 0x05,
    LG1XX_VOPC_DOMAIN_I32_CMPX = 0x0D,
    LG1XX_VOPC_DOMAIN_U32_CMPX = 0x0D,
} lg1xx_vopc_domain;

/* MUBUF: opcode = GCN VI/GFX8 编号（非 SI）。format/ubyte/sshort/atomic 全表，
 * 见 逆向/参考/ISA映射表补全.md §8.5 与 tools/isa/lg1xx_opmap.py::MUBUF_OP。 */
typedef enum {
    LG1XX_MUBUF_LOAD_FORMAT_X = 0x00, LG1XX_MUBUF_LOAD_FORMAT_XY = 0x01,
    LG1XX_MUBUF_LOAD_FORMAT_XYZ = 0x02, LG1XX_MUBUF_LOAD_FORMAT_XYZW = 0x03,
    LG1XX_MUBUF_STORE_FORMAT_X = 0x04, LG1XX_MUBUF_STORE_FORMAT_XY = 0x05,
    LG1XX_MUBUF_STORE_FORMAT_XYZ = 0x06, LG1XX_MUBUF_STORE_FORMAT_XYZW = 0x07,
    LG1XX_MUBUF_LOAD_UBYTE = 0x10, LG1XX_MUBUF_LOAD_SBYTE = 0x11,
    LG1XX_MUBUF_LOAD_USHORT = 0x12, LG1XX_MUBUF_LOAD_SSHORT = 0x13,
    LG1XX_MUBUF_LOAD_DWORD = 0x14, LG1XX_MUBUF_LOAD_DWORDX2 = 0x15,
    LG1XX_MUBUF_LOAD_DWORDX3 = 0x16, LG1XX_MUBUF_LOAD_DWORDX4 = 0x17,
    LG1XX_MUBUF_STORE_BYTE = 0x18, LG1XX_MUBUF_STORE_SHORT = 0x1A,
    LG1XX_MUBUF_STORE_DWORD = 0x1C, LG1XX_MUBUF_STORE_DWORDX2 = 0x1D,
    LG1XX_MUBUF_STORE_DWORDX3 = 0x1E, LG1XX_MUBUF_STORE_DWORDX4 = 0x1F,
    LG1XX_MUBUF_ATOMIC_SWAP = 0x40, LG1XX_MUBUF_ATOMIC_CMPSWAP = 0x41,
    LG1XX_MUBUF_ATOMIC_ADD = 0x42, LG1XX_MUBUF_ATOMIC_SUB = 0x43,
    LG1XX_MUBUF_ATOMIC_SMIN = 0x44, LG1XX_MUBUF_ATOMIC_UMIN = 0x45,
    LG1XX_MUBUF_ATOMIC_SMAX = 0x46, LG1XX_MUBUF_ATOMIC_UMAX = 0x47,
    LG1XX_MUBUF_ATOMIC_AND = 0x48, LG1XX_MUBUF_ATOMIC_OR = 0x49,
    LG1XX_MUBUF_ATOMIC_XOR = 0x4A, LG1XX_MUBUF_ATOMIC_INC = 0x4B,
    LG1XX_MUBUF_ATOMIC_DEC = 0x4C,
} lg1xx_mubuf_op;

/* MTBUF (typed buffer, 2 words).  opcode = the same 3-bit FORMAT opcode as
 * MUBUF's 0x00-0x07 format group; it closes to hardware word0[24:22].
 * Internal layout PROVEN against the closed compiler's own InstBits for all 32
 * `TBUFFER_*_vi` templates (e.g. TBUFFER_LOAD_FORMAT_XYZW_OFFSET_vi 0xe8018000
 * -> op=3 at w[17:15]; TBUFFER_STORE_FORMAT_X_BOTHEN_vi 0xe8023000 -> op=4 at
 * w[17], OFFEN at w[12], IDXEN at w[13]):
 *   w [11:0]=offset [12]=OFFEN [13]=IDXEN [17:15]=op [22:19]=dfmt(4b) [25:23]=nfmt(3b)
 *   w1[7:0]=vaddr  [15:8]=vdata [20:16]=srsrc>>2 [31:24]=soffset
 * dfmt/nfmt are width-matched (only free 4-bit / 3-bit read fields); no closed
 * TBUFFER .bin exists in the corpus to pin them independently. */
typedef enum {
    LG1XX_MTBUF_LOAD_FORMAT_X = 0, LG1XX_MTBUF_LOAD_FORMAT_XY = 1,
    LG1XX_MTBUF_LOAD_FORMAT_XYZ = 2, LG1XX_MTBUF_LOAD_FORMAT_XYZW = 3,
    LG1XX_MTBUF_STORE_FORMAT_X = 4, LG1XX_MTBUF_STORE_FORMAT_XY = 5,
    LG1XX_MTBUF_STORE_FORMAT_XYZ = 6, LG1XX_MTBUF_STORE_FORMAT_XYZW = 7,
} lg1xx_mtbuf_op;

/* MUBUF word0[23:16] 寻址模式位 (见 lg1xx_encoder.c::lg1xx_enc_mubuf_ex 定谳:
 * bit5=IDXEN, bit4=OFFEN, 低 4 位=offset[11:8])。二者可同时置位 = BOTHEN。 */
#define LG1XX_MUBUF_IDXEN 0x1u
#define LG1XX_MUBUF_OFFEN 0x2u

/* DS（LDS）：opcode = GCN SI 编号 verbatim（word0 = 0xE4 | op，byte0）。
 * 64 位对目标在 word1 中不置 0x80（与 SALU 的 pair 标志不同）。
 * 其余 97 条见 tools/isa/lg1xx_opmap.py::DS_OP。 */
typedef enum {
    LG1XX_DS_READ_B32 = 0x36, LG1XX_DS_READ_B64 = 0x76,
    LG1XX_DS_READ_I8 = 0x39, LG1XX_DS_READ_U8 = 0x3A,
    LG1XX_DS_READ_I16 = 0x3B, LG1XX_DS_READ_U16 = 0x3C,
    LG1XX_DS_WRITE_B32 = 0x0D, LG1XX_DS_WRITE_B64 = 0x4D,
    LG1XX_DS_ADD_RTN_U32 = 0x20, LG1XX_DS_MIN_RTN_U32 = 0x27,
    LG1XX_DS_MAX_RTN_I32 = 0x26, LG1XX_DS_XOR_RTN_B32 = 0x2B,
} lg1xx_ds_op;

/* MIMG (texture/image, >=2 words).  The 7-bit opcode lives at word0[24:18]
 * (bit24 = opcode bit6) and is COMPRESSED vs GCN's 8-bit field (K 定谳 §2.2:
 * GCN 8-bit opcode 的 bit25 恒 0，砍掉压成 [24:18]，数值不变).  The numeric
 * mapping below is the GCN SI column (MIMGInstructions.td mimgopc 四元组第一项);
 * image_sample=0x20 是 gfx700->SI 高置信主答案，VI=0x1b 待真机 A/B 排除.
 * IMAGE_GATHER4/GET_LOD 已按 SI 表修正为 0x40/0x60 (H 旧值 0x30/0x43 错). */
typedef enum {
    LG1XX_MIMG_IMAGE_LOAD = 0x00, LG1XX_MIMG_IMAGE_LOAD_MIP = 0x01,
    LG1XX_MIMG_IMAGE_STORE = 0x08, LG1XX_MIMG_IMAGE_STORE_MIP = 0x09,
    LG1XX_MIMG_IMAGE_GET_RESINFO = 0x0E,
    LG1XX_MIMG_IMAGE_SAMPLE = 0x20, LG1XX_MIMG_IMAGE_SAMPLE_C = 0x28,
    LG1XX_MIMG_IMAGE_GATHER4 = 0x40, LG1XX_MIMG_IMAGE_GET_LOD = 0x60,
} lg1xx_mimg_op;

/* EXP (export) target numbers (word0[9:4]; lg1xx_enc_exp takes `tgt` raw).
 * lg1xx_compiler.h already defines MRT0=0 / POS0=12 / PARAM0=32; PARAM1=33 was
 * the missing one.  实证 T2: closed_ops.json exp_param1 -> word0 `f000021f`
 * (tgt=0x21, done=0, vm=0, en=0xF), word1 `00010203`.  The encoder arithmetic
 * already reproduces it; this only names the target. */
#define LG1XX_EXP_TGT_PARAM1 33

/* ------------------------------------------------------------------ */
/* Encoder functions: write words into out[], return word count.       */
/* out must hold at least 8 uint32_t.                                  */
/* ------------------------------------------------------------------ */
int lg1xx_enc_sopp(uint32_t *out, lg1xx_sopp_op op, uint16_t imm16);
int lg1xx_enc_smem(uint32_t *out, lg1xx_smem_op op, const char *sdst,
                   const char *sbase, uint32_t imm);
int lg1xx_enc_sop1(uint32_t *out, lg1xx_sop1_op op, lg1xx_operand src0,
                   const char *sdst);
int lg1xx_enc_sop2(uint32_t *out, lg1xx_sop2_op op, lg1xx_operand src0,
                   lg1xx_operand src1, const char *sdst);
int lg1xx_enc_sopc(uint32_t *out, lg1xx_sopc_op op, lg1xx_operand src0,
                   lg1xx_operand src1);
/* SOPK: word0 = 0x80000000 | op<<24 | imm16<<8 | sdst (1 word).  纯 additive。 */
int lg1xx_enc_sopk(uint32_t *out, lg1xx_sopk_op op, uint16_t imm16,
                   const char *sdst);
int lg1xx_enc_vop1(uint32_t *out, lg1xx_vop1_op op, lg1xx_operand src0,
                   const char *vdst);
int lg1xx_enc_vop2(uint32_t *out, lg1xx_vop2_op op, lg1xx_operand src0,
                   lg1xx_operand src1, const char *vdst);
int lg1xx_enc_vop3(uint32_t *out, lg1xx_vop3_op op, lg1xx_operand src0,
                   lg1xx_operand src1, lg1xx_operand src2, const char *vdst);
/* mods = LG1XX_VOP3_MOD_SRC{0,1,2}_{ABS,NEG} 的按位或; 0 时与
 * lg1xx_enc_vop3() 逐字节相同。 */
int lg1xx_enc_vop3_mod(uint32_t *out, lg1xx_vop3_op op, lg1xx_operand src0,
                       lg1xx_operand src1, lg1xx_operand src2, const char *vdst,
                       uint32_t mods);
int lg1xx_enc_vopc(uint32_t *out, lg1xx_vopc_domain domain,
                   lg1xx_vopc_cond cond, int is_unsigned,
                   lg1xx_operand src0, lg1xx_operand src1, const char *sdst);
int lg1xx_enc_exp(uint32_t *out, uint8_t tgt, uint8_t en, uint8_t done, uint8_t vm,
                  const char *s0, const char *s1, const char *s2, const char *s3);
int lg1xx_enc_mubuf(uint32_t *out, lg1xx_mubuf_op op, const char *vdata,
                    const char *srsrc, uint8_t offset, lg1xx_operand vaddr);
/* 显式寻址模式/12 位 offset/soffset 的扩展入口。soffset==NULL 时不写
 * word1[31:24], 保持内联常量 0 (0x80, 历史行为)。addr_mode 取
 * LG1XX_MUBUF_IDXEN / LG1XX_MUBUF_OFFEN 的按位或 (0 = OFFSET)。 */
int lg1xx_enc_mubuf_ex(uint32_t *out, lg1xx_mubuf_op op, const char *vdata,
                       const char *srsrc, const char *soffset, uint16_t offset,
                       unsigned addr_mode, lg1xx_operand vaddr);
/* MTBUF (typed buffer load/store).  P4a literal port of the closed
 * `LoongGPUComp_decode_MTBUF` @0x1a4b738 -- see lg1xx_encoder.c for the
 * per-instruction address citations and the PROVEN/INFERRED split.
 * addr_mode takes LG1XX_MUBUF_IDXEN / LG1XX_MUBUF_OFFEN (0 = OFFSET).
 * Env-gated arm: returns -1 unless LG1XX_MTBUF=1 (default off). */
int lg1xx_enc_mtbuf(uint32_t *out, lg1xx_mtbuf_op op, uint8_t dfmt, uint8_t nfmt,
                    const char *vdata, const char *srsrc, const char *soffset,
                    uint16_t offset, unsigned addr_mode, lg1xx_operand vaddr);
/* VINTRP (vertex-attribute interpolation, 1 word).  Layout (R3-c):
 *   word[31:26]=110111b  word[25:24]=subop (p1=00 / p2=01 / mov=10)
 *   word[23:18]=attr(6b) word[17:16]=chan(x=0/y=1/z=2/w=3)
 *   word[15:8]=slot       word[7:0]=vdst
 *   slot: 0=p10 / 1=p20 / 2=p0 (>=3 invalid).  interp_mov (prefix 0xDE) is
 *   gpucomp byte-confirmed (de000002 / de0c0001 / de0c0101 / de0c0201 /
 *   de0d0001); p1 (0xDC) / p2 (0xDD) are 真机定谳 (闭源 fs_text.bin
 *   0xdc000002/0xdc010003/0xdd000102/0xdd010103 重心插值, 闭源纹理draw捕获
 *   对拍子代理报告 §5.1).
 *
 * Argument-order note: the pre-existing interp_mov entry point kept the
 * (attr, chan, vdst, param) order; `param` is renamed `slot` here and the
 * order is PRESERVED so the in-tree caller lg1xx_compiler.c::emit_interp
 * (outside this task's file ownership) keeps compiling unmodified.  The field
 * SET delivered is slot + chan + attr + vdst. */
int lg1xx_enc_interp_p1(uint32_t *out, uint8_t attr, uint8_t chan,
                        const char *vdst, uint8_t slot);
int lg1xx_enc_interp_p2(uint32_t *out, uint8_t attr, uint8_t chan,
                        const char *vdst, uint8_t slot);
int lg1xx_enc_interp_mov(uint32_t *out, uint8_t attr, uint8_t chan,
                         const char *vdst, uint8_t slot);

/* MIMG (texture/image, 2 words) -- STUB.  word0 layout is fork-decoder
 * bit-flip confirmed (K 定谳 §2.2); word1 operand layout is decoder bit-flip
 * (vdata[15:0] 直通, srsrc[20:16], ssamp[25:21]); opcode VALUES are GCN SI
 * reference only (image_sample=0x20，待真机 vs VI=0x1b).  `d16` 参数仅为兼容
 * 旧调用点而保留、恒忽略（本 fork MIMG 无独立 d16 位，K §3.2）。 */
int lg1xx_enc_mimg(uint32_t *out, uint8_t opcode, uint8_t dmask, uint8_t unorm,
                   uint8_t r128, uint8_t d16, const char *vaddr,
                   const char *vdata, const char *srsrc, const char *ssamp);
/* DS (LDS).  addr is always a VGPR string; vdst/data are NULL per the layout:
 * write (vdst==NULL): data<<8|addr ; read (data==NULL): vdst<<24|addr ;
 * atomic rtn (both set): vdst<<24|data<<8|addr. */
int lg1xx_enc_ds(uint32_t *out, lg1xx_ds_op op, const char *addr,
                 const char *vdst, const char *data);

#ifdef __cplusplus
}
#endif

#endif /* LG1XX_ENCODER_H */
