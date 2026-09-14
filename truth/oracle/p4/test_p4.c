/*
 * P4 —— interp.p1/p2（0xDC/0xDD）真机功能验证：树内 C 编码器逐字节自测。
 *
 * 用 IN-TREE 编码器（refs/mesa-modern/.../lg1xx_encoder.c，含 R3-c 合入的
 * interp_p1/p2）编码 P4 的最小 VS/FS，与硬编码期望字节断言，并落盘
 * p4_c_shaders.bin 供 Makefile 与 Python 生成器（p4_gen.py）逐字 cmp。
 *
 * 关键点：
 *  - interp_p1/p2 的 "slot" 参数在本语境下是 VSRC（p1 源 = 重心 I，p2 源 = 重心 J）。
 *  - EXP 的 done/vm 位由 lg1xx_enc_exp 的 done/vm 参数传入（闭源 h13/h14 +
 *    builder our_vs/our_fs 实证：VS pos0 done=1、FS mrt0 done=1,vm=1）。
 *
 * 编译（tools/isa/p4/Makefile 处理，树内编码器路径）：
 *   cc -std=c11 -Wall -Wextra -O2 -I<tree> -o test_p4 test_p4.c <tree>/lg1xx_encoder.c
 */
#include <stdio.h>
#include <string.h>

#include "lg1xx_encoder.h"

static uint32_t vs[64], fs[64];
static int vs_n = 0, fs_n = 0;
static int total = 0, pass = 0;

static void emit(uint32_t *buf, int *n, const uint32_t *w, int cnt)
{
    memcpy(&buf[*n], w, (size_t)cnt * 4);
    *n += cnt;
}

static void exp_emit(uint32_t *buf, int *n, uint8_t tgt, uint8_t en,
                     int done, int vm, const char *s0, const char *s1,
                     const char *s2, const char *s3)
{
    uint32_t w[2];
    int c = lg1xx_enc_exp(w, tgt, en, done, vm, s0, s1, s2, s3);
    emit(buf, n, w, c);
}

static void build_vs(void)
{
    uint32_t w[4];
    emit(vs, &vs_n, w, lg1xx_enc_vop1(w, LG1XX_VOP1_MOV_B32, lg1xx_fimm(1.0f), "v1"));
    emit(vs, &vs_n, w, lg1xx_enc_vop1(w, LG1XX_VOP1_MOV_B32, lg1xx_imm(0), "v2"));
    /* r = (vid==0) ? 1.0 : 0.0 */
    emit(vs, &vs_n, w, lg1xx_enc_vopc(w, LG1XX_VOPC_DOMAIN_U32, LG1XX_VOPC_EQ, 1, lg1xx_reg("v0"), lg1xx_imm(0), "s[0:1]"));
    emit(vs, &vs_n, w, lg1xx_enc_vop3(w, LG1XX_VOP3_CNDMASK_B32, lg1xx_imm(0), lg1xx_fimm(1.0f), lg1xx_reg("s[0:1]"), "v5"));
    /* g = (vid==1) ? 1.0 : 0.0 */
    emit(vs, &vs_n, w, lg1xx_enc_vopc(w, LG1XX_VOPC_DOMAIN_U32, LG1XX_VOPC_EQ, 1, lg1xx_reg("v0"), lg1xx_imm(1), "s[0:1]"));
    emit(vs, &vs_n, w, lg1xx_enc_vop3(w, LG1XX_VOP3_CNDMASK_B32, lg1xx_imm(0), lg1xx_fimm(1.0f), lg1xx_reg("s[0:1]"), "v6"));
    /* b = (vid==2) ? 1.0 : 0.0 */
    emit(vs, &vs_n, w, lg1xx_enc_vopc(w, LG1XX_VOPC_DOMAIN_U32, LG1XX_VOPC_EQ, 1, lg1xx_reg("v0"), lg1xx_imm(2), "s[0:1]"));
    emit(vs, &vs_n, w, lg1xx_enc_vop3(w, LG1XX_VOP3_CNDMASK_B32, lg1xx_imm(0), lg1xx_fimm(1.0f), lg1xx_reg("s[0:1]"), "v7"));
    /* x_t = (vid==1) ? 1.0 : 0.0 */
    emit(vs, &vs_n, w, lg1xx_enc_vopc(w, LG1XX_VOPC_DOMAIN_U32, LG1XX_VOPC_EQ, 1, lg1xx_reg("v0"), lg1xx_imm(1), "s[0:1]"));
    emit(vs, &vs_n, w, lg1xx_enc_vop3(w, LG1XX_VOP3_CNDMASK_B32, lg1xx_imm(0), lg1xx_fimm(1.0f), lg1xx_reg("s[0:1]"), "v3"));
    /* x = (vid==0) ? -1.0 : x_t */
    emit(vs, &vs_n, w, lg1xx_enc_vopc(w, LG1XX_VOPC_DOMAIN_U32, LG1XX_VOPC_NE, 1, lg1xx_reg("v0"), lg1xx_imm(0), "s[0:1]"));
    emit(vs, &vs_n, w, lg1xx_enc_vop3(w, LG1XX_VOP3_CNDMASK_B32, lg1xx_fimm(-1.0f), lg1xx_reg("v3"), lg1xx_reg("s[0:1]"), "v3"));
    /* y = (vid==2) ? 1.0 : -1.0 */
    emit(vs, &vs_n, w, lg1xx_enc_vopc(w, LG1XX_VOPC_DOMAIN_U32, LG1XX_VOPC_EQ, 1, lg1xx_reg("v0"), lg1xx_imm(2), "s[0:1]"));
    emit(vs, &vs_n, w, lg1xx_enc_vop3(w, LG1XX_VOP3_CNDMASK_B32, lg1xx_fimm(-1.0f), lg1xx_fimm(1.0f), lg1xx_reg("s[0:1]"), "v0"));
    /* exp pos0 (tgt=12 done=1) + exp param0 (tgt=32) */
    exp_emit(vs, &vs_n, 12, 0xF, 1, 0, "v3", "v0", "v2", "v1");
    exp_emit(vs, &vs_n, 32, 0xF, 0, 0, "v5", "v6", "v7", "v1");
    emit(vs, &vs_n, w, lg1xx_enc_sopp(w, LG1XX_SOPP_ENDPGM, 0));
}

static void build_fs(void)
{
    uint32_t w[4];
    emit(fs, &fs_n, w, lg1xx_enc_sop1(w, LG1XX_SOP1_MOV_B32, lg1xx_reg("s9"), "m0"));
    emit(fs, &fs_n, w, lg1xx_enc_interp_p1(w, 0, 0, "v2", 0));  /* attr0.x, VSRC=v0 */
    emit(fs, &fs_n, w, lg1xx_enc_interp_p2(w, 0, 0, "v2", 1));  /* attr0.x, VSRC=v1 */
    emit(fs, &fs_n, w, lg1xx_enc_interp_p1(w, 0, 1, "v3", 0));  /* attr0.y */
    emit(fs, &fs_n, w, lg1xx_enc_interp_p2(w, 0, 1, "v3", 1));
    emit(fs, &fs_n, w, lg1xx_enc_interp_p1(w, 0, 2, "v4", 0));  /* attr0.z */
    emit(fs, &fs_n, w, lg1xx_enc_interp_p2(w, 0, 2, "v4", 1));
    emit(fs, &fs_n, w, lg1xx_enc_vop1(w, LG1XX_VOP1_MOV_B32, lg1xx_fimm(1.0f), "v5"));
    exp_emit(fs, &fs_n, 0, 0xF, 1, 1, "v2", "v3", "v4", "v5");
    emit(fs, &fs_n, w, lg1xx_enc_sopp(w, LG1XX_SOPP_ENDPGM, 0));
}

static void check(const char *name, const uint32_t *got, int n, const uint32_t *exp)
{
    int ok = 1;
    total++;
    for (int i = 0; i < n; i++) {
        if (got[i] != exp[i]) {
            printf("  FAIL %s word[%d]: got %08x exp %08x\n", name, i, got[i], exp[i]);
            ok = 0;
        }
    }
    if (ok) {
        pass++;
        printf("  OK   %s (%d words)\n", name, n);
    }
}

int main(void)
{
    static const uint32_t exp_vs[] = {
        0xd801f201, 0xd8018002,
        0xe80ca001, 0x00008000, 0xe8100000, 0x0500f280,
        0xe80ca001, 0x00008100, 0xe8100000, 0x0600f280,
        0xe80ca001, 0x00008200, 0xe8100000, 0x0700f280,
        0xe80ca001, 0x00008100, 0xe8100000, 0x0300f280,
        0xe80cd001, 0x00008000, 0xe8100008, 0x030003f3,
        0xe80ca001, 0x00008200, 0xe8100000, 0x0000f2f3,
        0xf00008cf, 0x01020003,
        0xf000020f, 0x01070605,
        0xe0000001,
    };
    static const uint32_t exp_fs[] = {
        0xd400097c,
        0xdc000002, 0xdd000102,
        0xdc010003, 0xdd010103,
        0xdc020004, 0xdd020104,
        0xd801f205,
        0xf000180f, 0x05040302,
        0xe0000001,
    };

    build_vs();
    build_fs();
    check("vs", vs, vs_n, exp_vs);
    check("fs", fs, fs_n, exp_fs);

    FILE *fp = fopen("p4_c_shaders.bin", "wb");
    if (fp) {
        fwrite(vs, 4, (size_t)vs_n, fp);
        fwrite(fs, 4, (size_t)fs_n, fp);
        fclose(fp);
    }

    printf("\n=== %d/%d shaders passed, VS %d words + FS %d words ===\n",
           pass, total, vs_n, fs_n);
    if (pass == total) {
        printf("ALL P4 SELF-TESTS PASSED (byte-for-byte)\n");
        return 0;
    }
    printf("%d shader(s) FAILED\n", total - pass);
    return 1;
}
