/*
 * r5_opmap -- R5 补采剩余缺口的 C 侧单测。
 *
 * 自包含最小编码器（镜像 r5_opmap.py 的字段布局），逐条重编码 R5 定谳/新增
 * 指令，与权威机器字逐字比对：
 *   interp.p1/p2  oracle = 闭源捕获 fs_text.bin
 *   buffer_format_xyz oracle = 反汇编 .so + 连续序列
 *   VOP3/DS/SOPP  oracle = libloong-gpucomp.so.1 离线 dump（out/gpucomp/ 下 .text）
 *
 * 布局（小端 byte3[31:24]..byte0[7:0]）：
 *   VINTRP [31:26]=110111b [25:24]=subop [23:18]=attr [17:16]=chan
 *          [15:8]=VSRC(p1/p2)/slot(mov) [7:0]=vdst
 *   MUBUF  word0=[31:24]=0xF8 [15:8]=offset [7:0]=op ; word1=0x80000000|srsrc|vdata|soffset
 *   VOP3   word0=[31:24]=0xE8 [23:16]=op_hi [15:8]=op_lo [7:0]=flags
 *          (bit0=src0 VGPR, bit3=src1 VGPR, bit6=src2 VGPR)
 *   VOP1e32 [31:24]=0xD8|src0_VGPR [23:16]=op [15:8]=src0 [7:0]=vdst
 *   DS     word0=[31:24]=0xE4 [7:0]=op ; word1 分 read/write/atomic
 *   SOPP   [31:24]=0xE0 [23:8]=imm16 [7:0]=op
 *
 * 运行：make test  (或 cc -o test_r5 test_r5.c && ./test_r5)
 */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static int failures = 0;
static int total = 0;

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
    if (ok) printf("  OK   %s\n", name);
    else failures++;
}

static uint32_t reg_field(const char *r)
{
    if (strcmp(r, "m0") == 0) return 0x7C;
    const char *p = r + 1;
    if (*p == '[') p += 1;
    uint32_t n = 0;
    while (*p >= '0' && *p <= '9') { n = n * 10 + (*p - '0'); p++; }
    return n;
}

static int enc_vintrp(uint32_t *out, uint32_t prefix, uint32_t attr, uint32_t chan,
                      uint32_t operand, const char *vdst)
{
    out[0] = (prefix << 24) | (attr << 18) | (chan << 16) | (operand << 8) | reg_field(vdst);
    return 1;
}

static int enc_vop3(uint32_t *out, uint16_t op, uint32_t f0, uint32_t f1,
                    uint32_t f2, uint32_t flags, uint32_t vdst)
{
    out[0] = 0xE8000000u | (((uint32_t)(op >> 8)) << 16) | (((uint32_t)(op & 0xFF)) << 8) | flags;
    out[1] = (vdst << 24) | (f2 << 16) | (f1 << 8) | f0;
    return 2;
}

static int enc_vop1_e32(uint32_t *out, uint32_t op, uint32_t src0, uint32_t vdst, int src0_vgpr)
{
    out[0] = ((0xD8u | (src0_vgpr ? 1u : 0u)) << 24) | (op << 16) | (src0 << 8) | vdst;
    return 1;
}

static int enc_ds(uint32_t *out, uint32_t op, const char *addr, const char *vdst,
                  const char *data)
{
    out[0] = 0xE4000000u | op;
    if (vdst == NULL) out[1] = (reg_field(data) << 8) | reg_field(addr);
    else if (data == NULL) out[1] = (reg_field(vdst) << 24) | reg_field(addr);
    else out[1] = (reg_field(vdst) << 24) | (reg_field(data) << 8) | reg_field(addr);
    return 2;
}

static int enc_mubuf(uint32_t *out, uint32_t op, const char *srsrc)
{
    out[0] = 0xF8000000u | op;
    out[1] = 0x80000000u | (reg_field(srsrc) << 16);
    return 2;
}

static int enc_sopp(uint32_t *out, uint32_t op)
{
    out[0] = 0xE0000000u | op;
    return 1;
}

/* ---- opcode constants ---- */
#define V_MED3    0x1D60
#define V_CUBEID  0x1C40
#define V_CUBEMA  0x1C70
#define V_CUBESC  0x1C50
#define V_CUBETC  0x1C60
#define V_SAD     0x1D90
#define V_MSAD    0x1E40
#define V_LERP    0x1CD0
#define V_READLANE  0x2890
#define V_WRITELANE 0x28A0

static void test_vintrp(void)
{
    uint32_t b[1];
    enc_vintrp(b, 0xDC, 0, 0, 0, "v2"); { uint32_t e[1] = {0xdc000002}; check("interp_p1 v2,v0,attr0.x", b, 1, e); }
    enc_vintrp(b, 0xDC, 0, 1, 0, "v3"); { uint32_t e[1] = {0xdc010003}; check("interp_p1 v3,v0,attr0.y", b, 1, e); }
    enc_vintrp(b, 0xDD, 0, 0, 1, "v2"); { uint32_t e[1] = {0xdd000102}; check("interp_p2 v2,v1,attr0.x", b, 1, e); }
    enc_vintrp(b, 0xDD, 0, 1, 1, "v3"); { uint32_t e[1] = {0xdd010103}; check("interp_p2 v3,v1,attr0.y", b, 1, e); }
    enc_vintrp(b, 0xDE, 3, 0, 0, "v1"); { uint32_t e[1] = {0xde0c0001}; check("interp_mov v1,p10,attr3.x", b, 1, e); }
}

static void test_mubuf_fmt(void)
{
    uint32_t b[2], e0[2] = {0xf8000002, 0x80000000}, e1[2] = {0xf8000006, 0x80000000};
    enc_mubuf(b, 0x02, "s[0:3]"); check("buffer_load_format_xyz", b, 2, e0);
    enc_mubuf(b, 0x06, "s[0:3]"); check("buffer_store_format_xyz", b, 2, e1);
}

static void test_vop3_new(void)
{
    uint32_t b[2];
    /* 3-operand float: src0=v2 src1=v3 src2=v4 -> flags 0x49 */
    struct { uint16_t op; const char *n; uint32_t w0; } c[] = {
        {V_MED3, "v_med3_f32", 0xe81d6049}, {V_CUBEID, "v_cubeid_f32", 0xe81c4049},
        {V_CUBEMA, "v_cubema_f32", 0xe81c7049}, {V_CUBESC, "v_cubesc_f32", 0xe81c5049},
        {V_CUBETC, "v_cubetc_f32", 0xe81c6049},
    };
    for (size_t i = 0; i < sizeof(c) / sizeof(c[0]); i++) {
        uint32_t e[2] = {c[i].w0, 0x02040302};
        enc_vop3(b, c[i].op, 2, 3, 4, 0x49, 2);
        check(c[i].n, b, 2, e);
    }
    /* integer 3-operand: src0=s4 src1=v2 src2=v3 -> flags 0x48 */
    uint32_t e[2] = {0xe81d9048, 0x02030204}; enc_vop3(b, V_SAD, 4, 2, 3, 0x48, 2); check("v_sad_u32", b, 2, e);
    e[0] = 0xe81e4048; enc_vop3(b, V_MSAD, 4, 2, 3, 0x48, 2); check("v_msad_u8", b, 2, e);
    e[0] = 0xe81cd048; enc_vop3(b, V_LERP, 4, 2, 3, 0x48, 2); check("v_lerp_u8", b, 2, e);
    /* readlane s2,v0,0 : src0=v0(0) src1=inline0(0x80) flags=0x01 */
    e[0] = 0xe8289001; e[1] = 0x02008000; enc_vop3(b, V_READLANE, 0, 0x80, 0, 0x01, 2); check("v_readlane_b32", b, 2, e);
    /* writelane v3,s0,7 : src0=s0(0) src1=inline7(0x87) flags=0x00 */
    e[0] = 0xe828a000; e[1] = 0x03008700; enc_vop3(b, V_WRITELANE, 0, 0x87, 0, 0x00, 3); check("v_writelane_b32", b, 2, e);
    /* readfirstlane s2,v0 : VOP1 e32 op=0x02 */
    uint32_t b1[1];
    enc_vop1_e32(b1, 0x02, 0, 2, 1); { uint32_t ee[1] = {0xd9020002}; check("v_readfirstlane_b32", b1, 1, ee); }
}

static void test_ds(void)
{
    uint32_t b[2];
    struct { uint32_t op; const char *n; } c[] = {
        {0x3f, "ds_bpermute_b32"}, {0x21, "ds_sub_rtn_u32"}, {0x25, "ds_min_rtn_i32"},
        {0x28, "ds_max_rtn_u32"}, {0x29, "ds_and_rtn_b32"}, {0x2a, "ds_or_rtn_b32"},
        {0x2d, "ds_wrxchg_rtn_b32"},
    };
    for (size_t i = 0; i < sizeof(c) / sizeof(c[0]); i++) {
        uint32_t e[2] = {0xE4000000u | c[i].op, 0x02000001};
        enc_ds(b, c[i].op, "v1", "v2", "v0");
        check(c[i].n, b, 2, e);
    }
    struct { uint32_t op; const char *n; } w[] = {
        {0x01, "ds_sub_u32"}, {0x05, "ds_min_i32"}, {0x08, "ds_max_u32"},
        {0x09, "ds_and_b32"}, {0x0a, "ds_or_b32"}, {0x1e, "ds_write_b8"},
        {0x1f, "ds_write_b16"},
    };
    for (size_t i = 0; i < sizeof(w) / sizeof(w[0]); i++) {
        uint32_t e[2] = {0xE4000000u | w[i].op, 0x00000001};
        enc_ds(b, w[i].op, "v1", NULL, "v0");
        check(w[i].n, b, 2, e);
    }
}

static void test_sopp(void)
{
    uint32_t b[1];
    enc_sopp(b, 0x0a); { uint32_t e[1] = {0xe000000a}; check("s_barrier", b, 1, e); }
    enc_sopp(b, 0x0c); { uint32_t e[1] = {0xe000000c}; check("s_waitcnt", b, 1, e); }
}

int main(void)
{
    printf("[r5_opmap] C-side authoritative machine-word checks\n");
    test_vintrp();
    test_mubuf_fmt();
    test_vop3_new();
    test_ds();
    test_sopp();
    if (failures == 0) {
        printf("\n=== r5_opmap C self-test PASSED (%d checks) ===\n", total);
        return 0;
    }
    printf("\n=== r5_opmap C self-test: %d/%d FAILED ===\n", failures, total);
    return 1;
}
