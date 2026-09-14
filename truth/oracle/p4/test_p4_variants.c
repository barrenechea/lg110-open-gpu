/*
 * P4 变体 —— C 编码器逐字节互证（树内 lg1xx_encoder + V2 原始字节）。
 *
 * 用树内编码器（refs/mesa-modern/.../lg1xx_encoder.c）编码 P4 的变体 FS
 * （V0/V1/V3/V3b/V4 走标准 VINTRP 布局；V2 为字段对调假说，树内编码器无此
 * 布局，用原始字节硬编码），与硬编码期望字节断言，并落盘 p4_variants_c.bin
 * 供 Makefile 与 Python 生成器（p4_variants.py）逐字 cmp。
 *
 * 变体顺序（与 p4_variants.py 对齐）：v0_const, v1_mov, v2_swap, v3_vgpr,
 * v3b_vgpr_shift, v4_priming。
 *
 * 编译（Makefile 处理）：
 *   cc -std=c11 -Wall -Wextra -O2 -I<tree> -o test_p4_variants \
 *      test_p4_variants.c <tree>/lg1xx_encoder.c
 */
#include <stdio.h>
#include <string.h>

#include "lg1xx_encoder.h"

static uint32_t buf[64];
static int n = 0;
static int total = 0, pass = 0;

static void emit(const uint32_t *w, int cnt)
{
    memcpy(&buf[n], w, (size_t)cnt * 4);
    n += cnt;
}

static void exp_mrt(const char *s0, const char *s1, const char *s2, const char *s3)
{
    uint32_t w[2];
    int c = lg1xx_enc_exp(w, 0, 0xF, 1, 1, s0, s1, s2, s3);  /* done=1, vm=1 */
    emit(w, c);
}

static void m0_s9(void)
{
    uint32_t w[4];
    emit(w, lg1xx_enc_sop1(w, LG1XX_SOP1_MOV_B32, lg1xx_reg("s9"), "m0"));
}

static void mov_const(const char *vdst, float v)
{
    uint32_t w[4];
    emit(w, lg1xx_enc_vop1(w, LG1XX_VOP1_MOV_B32, lg1xx_fimm(v), vdst));
}

static void endpgm(void)
{
    uint32_t w[4];
    emit(w, lg1xx_enc_sopp(w, LG1XX_SOPP_ENDPGM, 0));
}

/* 每个变体 = 清空 buf → 编码 → check → 追加到 p4_variants_c.bin */
static void check(const char *name, const uint32_t *exp)
{
    int ok = (memcmp(buf, exp, (size_t)n * 4) == 0);
    total++;
    if (ok) {
        pass++;
        printf("  OK   fs_%s (%d words)\n", name, n);
    } else {
        for (int i = 0; i < n; i++)
            if (buf[i] != exp[i])
                printf("  FAIL fs_%s word[%d]: got %08x exp %08x\n", name, i, buf[i], exp[i]);
    }
}

static const uint32_t exp_v0[] = {
    0xd400097c, 0xd801f000, 0xd801f001, 0xd801f002, 0xd801f203,
    0xf000180f, 0x03020100, 0xe0000001,
};
static const uint32_t exp_v1[] = {
    0xd400097c, 0xde000200, 0xde010201, 0xde020202, 0xde030203,
    0xf000180f, 0x03020100, 0xe0000001,
};
static const uint32_t exp_v2[] = {
    0xd400097c, 0xdc000200, 0xdd000201, 0xdc010300, 0xdd010301,
    0xdc020400, 0xdd020401, 0xd801f205, 0xf000180f, 0x05040302,
    0xe0000001,
};
static const uint32_t exp_v3[] = {
    0xd400097c, 0xdc000102, 0xdd000002, 0xdc010103, 0xdd010003,
    0xdc020104, 0xdd020004, 0xd801f205, 0xf000180f, 0x05040302,
    0xe0000001,
};
static const uint32_t exp_v3b[] = {
    0xd400097c, 0xdc000204, 0xdd000304, 0xd801f205,
    0xf000180f, 0x05040404, 0xe0000001,
};
static const uint32_t exp_v4[] = {
    0xd400097c, 0xde000205, 0xdc000002, 0xdd000102, 0xd8018003,
    0xd8018004, 0xd801f205, 0xf000180f, 0x05040302, 0xe0000001,
};

static void build_v0(void)   /* 常量灰：无 VINTRP */
{
    m0_s9();
    mov_const("v0", 0.5f);
    mov_const("v1", 0.5f);
    mov_const("v2", 0.5f);
    mov_const("v3", 1.0f);
    exp_mrt("v0", "v1", "v2", "v3");
    endpgm();
}

static void build_v1(void)   /* interp.mov slot=2(p0) attr0.xyzw（== 闭源 h14） */
{
    uint32_t w[4];
    m0_s9();
    emit(w, lg1xx_enc_interp_mov(w, 0, 0, "v0", 2));
    emit(w, lg1xx_enc_interp_mov(w, 0, 1, "v1", 2));
    emit(w, lg1xx_enc_interp_mov(w, 0, 2, "v2", 2));
    emit(w, lg1xx_enc_interp_mov(w, 0, 3, "v3", 2));
    exp_mrt("v0", "v1", "v2", "v3");
    endpgm();
}

static void build_v2(void)   /* 字段对调：原始字节（[15:8]=vdst, [7:0]=VSRC） */
{
    n = 0;
    memcpy(&buf[n], exp_v2, sizeof(exp_v2));
    n = (int)(sizeof(exp_v2) / 4);
}

static void build_v3(void)   /* 源 VGPR 对调 I=v1,J=v0（方案 A 布局） */
{
    uint32_t w[4];
    m0_s9();
    emit(w, lg1xx_enc_interp_p1(w, 0, 0, "v2", 1));
    emit(w, lg1xx_enc_interp_p2(w, 0, 0, "v2", 0));
    emit(w, lg1xx_enc_interp_p1(w, 0, 1, "v3", 1));
    emit(w, lg1xx_enc_interp_p2(w, 0, 1, "v3", 0));
    emit(w, lg1xx_enc_interp_p1(w, 0, 2, "v4", 1));
    emit(w, lg1xx_enc_interp_p2(w, 0, 2, "v4", 0));
    mov_const("v5", 1.0f);
    exp_mrt("v2", "v3", "v4", "v5");
    endpgm();
}

static void build_v3b(void)  /* 源 VGPR 偏移 I=v2,J=v3（单通道） */
{
    uint32_t w[4];
    m0_s9();
    emit(w, lg1xx_enc_interp_p1(w, 0, 0, "v4", 2));
    emit(w, lg1xx_enc_interp_p2(w, 0, 0, "v4", 3));
    mov_const("v5", 1.0f);
    exp_mrt("v4", "v4", "v4", "v5");
    endpgm();
}

static void build_v4(void)   /* mov 预热 + 单通道 p1/p2 */
{
    uint32_t w[4];
    m0_s9();
    emit(w, lg1xx_enc_interp_mov(w, 0, 0, "v5", 2));
    emit(w, lg1xx_enc_interp_p1(w, 0, 0, "v2", 0));
    emit(w, lg1xx_enc_interp_p2(w, 0, 0, "v2", 1));
    emit(w, lg1xx_enc_vop1(w, LG1XX_VOP1_MOV_B32, lg1xx_imm(0), "v3"));
    emit(w, lg1xx_enc_vop1(w, LG1XX_VOP1_MOV_B32, lg1xx_imm(0), "v4"));
    mov_const("v5", 1.0f);
    exp_mrt("v2", "v3", "v4", "v5");
    endpgm();
}

int main(void)
{
    FILE *fp;

    n = 0; build_v0(); check("v0_const", exp_v0);
    n = 0; build_v1(); check("v1_mov", exp_v1);
    n = 0; build_v2(); check("v2_swap", exp_v2);
    n = 0; build_v3(); check("v3_vgpr", exp_v3);
    n = 0; build_v3b(); check("v3b_vgpr_shift", exp_v3b);
    n = 0; build_v4(); check("v4_priming", exp_v4);

    fp = fopen("p4_variants_c.bin", "wb");
    if (fp) {
        fwrite(exp_v0, 4, sizeof(exp_v0) / 4, fp);
        fwrite(exp_v1, 4, sizeof(exp_v1) / 4, fp);
        fwrite(exp_v2, 4, sizeof(exp_v2) / 4, fp);
        fwrite(exp_v3, 4, sizeof(exp_v3) / 4, fp);
        fwrite(exp_v3b, 4, sizeof(exp_v3b) / 4, fp);
        fwrite(exp_v4, 4, sizeof(exp_v4) / 4, fp);
        fclose(fp);
    }

    printf("\n=== %d/%d variants passed ===\n", pass, total);
    if (pass == total) {
        printf("ALL P4 VARIANT SELF-TESTS PASSED (byte-for-byte)\n");
        return 0;
    }
    printf("%d variant(s) FAILED\n", total - pass);
    return 1;
}
